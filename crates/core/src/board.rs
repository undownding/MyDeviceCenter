//! Read-only board diagnostics. The caller decides whether to run elevated.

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
#[serde(rename_all(deserialize = "PascalCase"))]
pub struct FanPolicy {
    pub error_code: u32,
    pub low_limit: Option<u32>,
    pub mode: Option<String>,
    pub profile: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Sensors {
    pub elevated: bool,
    pub cpu_package_c: Option<f32>,
    pub motherboard: String,
    pub channels: Vec<Channel>,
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

/// Keep one LHM session open. Dropping the input pipe also stops the collector
/// if its parent process exits unexpectedly.
pub fn watch(
    package: &std::path::Path,
    mut publish: impl FnMut(&Report) -> bool,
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
    let mut last_policy = std::time::Instant::now();
    for line in lines {
        report.sensors = serde_json::from_str(&line?).map_err(|e| e.to_string());
        if last_policy.elapsed().as_secs() >= 10 {
            report.fan_policy = fan_policy(0).map_err(|e| e.to_string());
            last_policy = std::time::Instant::now();
        }
        if !publish(&report) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        writeln!(input, "next")?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        report.sensors = Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        publish(&report);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
