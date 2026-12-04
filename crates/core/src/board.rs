//! Board diagnostics and bounded, session-only control via the verified LHM package.

use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use wmi::WMIConnection;

#[derive(Debug, Deserialize, Serialize)]
pub struct Report {
    pub fan_type: u8,
    pub fan_policy: Result<FanPolicy, String>,
    pub sensors: Result<Sensors, String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct FanPolicy {
    // WMI uses PascalCase. The service and CLI serialize snake_case JSON.
    #[serde(alias = "ErrorCode")]
    pub error_code: u32,
    #[serde(alias = "LowLimit")]
    pub low_limit: Option<u32>,
    #[serde(alias = "Mode")]
    pub mode: Option<String>,
    #[serde(alias = "Profile")]
    pub profile: Option<String>,
    #[serde(alias = "Source")]
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Sensors {
    pub elevated: bool,
    pub cpu_package_c: Option<f32>,
    pub motherboard: String,
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub controls: Vec<u8>,
    #[serde(default)]
    pub applied: Option<[u8; 2]>,
    #[serde(default)]
    pub control_error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Channel {
    pub chip: String,
    pub id: String,
    pub name: String,
    pub unit: String,
    pub value: f32,
}

pub fn read(fan_type: u8) -> Report {
    Report {
        fan_type,
        fan_policy: fan_policy(fan_type).map_err(|e| e.to_string()),
        sensors: sensors(),
    }
}

fn fan_policy(fan_type: u8) -> Result<FanPolicy, Box<dyn std::error::Error>> {
    #[derive(Deserialize)]
    #[serde(rename = "ASUSManagement")]
    struct AsusManagement {
        #[serde(rename = "__Path")]
        path: String,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "PascalCase")]
    struct Input {
        fan_type: u8,
    }

    let connection = WMIConnection::with_namespace_path(r"ROOT\WMI")?;
    let instances: Vec<AsusManagement> =
        connection.raw_query("SELECT * FROM ASUSManagement WHERE Active = TRUE")?;
    let instance = instances
        .first()
        .ok_or("No active ASUSManagement instance")?;
    let policy: FanPolicy = connection.exec_instance_method::<AsusManagement, _>(
        &instance.path,
        "GetFanPolicy",
        Input { fan_type },
    )?;
    if policy.error_code != 0 {
        return Err(format!("GetFanPolicy returned ErrorCode={}", policy.error_code).into());
    }
    Ok(policy)
}

fn sensor_command() -> Result<Command, String> {
    let shell =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(shell);
    command
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        // Windows PowerShell 5.1 needs its own built-in modules even under pwsh 7.
        .env_remove("PSModulePath")
        .env_remove("MDC_SENSOR_ARCHIVE")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("sensors.ps1"),
        ]);
    Ok(command)
}

fn sensors() -> Result<Sensors, String> {
    let output = sensor_command()?.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid sensor response: {e}"))
}

/// Only one channel may be controlled in a session at a time. The helper never
/// receives an executable, a script, a path or an arbitrary hardware register.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum FanCommand {
    #[default]
    Automatic,
    Duty(u8, u8),
}
impl FanCommand {
    pub fn decode(bytes: [u8; 2]) -> io::Result<Self> {
        match bytes {
            [255, 0] => Ok(Self::Automatic),
            [i @ 0..=6, p @ 40..=100] => Ok(Self::Duty(i, p)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid fan request",
            )),
        }
    }
    pub fn encode(self) -> [u8; 2] {
        match self {
            Self::Automatic => [255, 0],
            Self::Duty(i, p) => [i, p],
        }
    }
}

/// Keep one LHM session open. Dropping the input pipe also stops the collector
/// if its parent process exits unexpectedly.
pub fn watch(
    package: &std::path::Path,
    mut publish: impl FnMut(&mut Report) -> Option<FanCommand>,
) -> io::Result<()> {
    let mut report = Report {
        fan_type: 0,
        fan_policy: fan_policy(0).map_err(|e| e.to_string()),
        sensors: Err("Waiting for sensors".into()),
    };
    let mut child = sensor_command()
        .map_err(io::Error::other)?
        .env("MDC_SENSOR_ARCHIVE", package)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next_sample = std::time::Instant::now();
    let mut last_policy = std::time::Instant::now();
    for line in lines {
        report.sensors = serde_json::from_str(&line?).map_err(|e| e.to_string());
        if last_policy.elapsed().as_secs() >= 10 {
            report.fan_policy = fan_policy(0).map_err(|e| e.to_string());
            last_policy = std::time::Instant::now();
        }
        // Request fresh feedback immediately before writing to the collector.
        std::thread::sleep(next_sample.saturating_duration_since(std::time::Instant::now()));
        next_sample = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let Some(request) = publish(&mut report) else {
            break;
        };
        let [i, p] = FanCommand::decode(request.encode())?.encode();
        writeln!(input, "{i},{p}")?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        report.sensors = Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        publish(&mut report);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_cannot_address_unknown_channels_or_unsafe_duty() {
        assert!(FanCommand::decode([7, 100]).is_err());
        assert!(FanCommand::decode([0, 39]).is_err());
        assert!(FanCommand::decode([0, 101]).is_err());
        for cmd in [
            FanCommand::Automatic,
            FanCommand::Duty(6, 40),
            FanCommand::Duty(0, 100),
        ] {
            assert_eq!(FanCommand::decode(cmd.encode()).unwrap(), cmd);
        }
    }

    #[test]
    fn service_report_preserves_wmi_fields_across_the_pipe() {
        let report = Report {
            fan_type: 0,
            fan_policy: serde_json::from_str::<FanPolicy>(
                r#"{"ErrorCode":0,"LowLimit":200,"Mode":"PWM","Profile":"STANDARD","Source":"CPU"}"#,
            ).map_err(|e| e.to_string()),
            sensors: Ok(Sensors {
                elevated:true, cpu_package_c:Some(51.), motherboard:"ASUS".into(),
                channels:vec![],controls:vec![],applied:None,control_error:None
            }),
        };
        let mut bytes = serde_json::to_vec(&report).unwrap();
        bytes.push(b'\n');
        let decoded: Report = serde_json::from_slice(&bytes).unwrap();
        let policy = decoded.fan_policy.unwrap();
        assert_eq!(policy.error_code, 0);
        assert_eq!(policy.low_limit, Some(200));
        assert_eq!(policy.mode.as_deref(), Some("PWM"));
        assert_eq!(policy.profile.as_deref(), Some("STANDARD"));
        assert_eq!(policy.source.as_deref(), Some("CPU"));
        assert_eq!(decoded.sensors.unwrap().cpu_package_c, Some(51.));
        assert!(serde_json::from_str::<FanPolicy>("{}").is_err());
    }

    #[test]
    fn firmware_fields_allow_a_missing_temperature_source() {
        let policy: FanPolicy = serde_json::from_str(
            r#"{"ErrorCode":0,"LowLimit":200,"Mode":"PWM","Profile":"STANDARD","Source":null}"#,
        )
        .unwrap();
        assert_eq!(policy.low_limit, Some(200));
        assert_eq!(policy.profile.as_deref(), Some("STANDARD"));
        assert!(policy.source.is_none());
    }

    #[test]
    fn stopped_fan_is_distinct_from_an_unavailable_temperature() {
        let sensors: Sensors = serde_json::from_str(
            r#"{
            "elevated":true,"cpu_package_c":null,"motherboard":"ASUS",
            "channels":[{"chip":"NCT6701D","id":"/fan/3","name":"Fan #4","unit":"RPM","value":0}]
        }"#,
        )
        .unwrap();
        assert!(sensors.cpu_package_c.is_none());
        assert_eq!(sensors.channels[0].value, 0.0);
    }
}
