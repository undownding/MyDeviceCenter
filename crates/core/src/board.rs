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

mod profiles;
use profiles::PROFILES;
pub use profiles::{FanHeaders, FanProfile, fan_headers, fan_profile};

impl Sensors {
    pub fn fan(&self, index: usize) -> Option<&Channel> {
        let profile = fan_profile(&self.motherboard)?;
        let mut matches = self
            .channels
            .iter()
            .filter(|c| profile.fan_index(c) == Some(index));
        let channel = matches.next()?;
        matches.next().is_none().then_some(channel)
    }

    /// Include unmapped tachometers without inventing a control index.
    pub fn monitor_fans(&self) -> impl Iterator<Item = &Channel> {
        let profile = fan_profile(&self.motherboard);
        self.channels.iter().filter(move |c| {
            c.unit == "RPM"
                && !c.id.starts_with("/gpu-")
                && profile.is_none_or(|p| p.fan_index(c).is_none_or(|i| p.headers[i].is_some()))
        })
    }

    pub fn can_control(&self, i: u8) -> bool {
        self.elevated
            && self.controls.contains(&i)
            && fan_profile(&self.motherboard).is_some_and(|p| p.allows(i))
            && self.cpu_package_c.is_some_and(|t| t > 0. && t < 120.)
            && self
                .fan(i as usize)
                .is_some_and(|c| c.value.is_finite() && c.value > 0.)
    }

    // Recheck older service reports too. Never infer write access from a matching chip alone.
    pub fn apply_fan_profile(&mut self) {
        let Some(profile) = fan_profile(&self.motherboard) else {
            self.controls.clear();
            self.applied = None;
            return;
        };
        for channel in &mut self.channels {
            if let Some(i) = profile.fan_index(channel)
                && let Some(name) = profile.headers[i]
            {
                name.clone_into(&mut channel.name);
            }
        }
        self.controls.retain(|&i| {
            profile.allows(i)
                && self
                    .channels
                    .iter()
                    .filter(|c| profile.fan_index(c) == Some(i as usize))
                    .count()
                    == 1
        });
        self.applied = self.applied.filter(|a| self.controls.contains(&a[0]));
    }
}

fn parse_sensors(bytes: &[u8]) -> Result<Sensors, String> {
    let mut sample: Sensors =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid sensor response: {e}"))?;
    sample.apply_fan_profile();
    Ok(sample)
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

    // Deserialize WMI outputs with a single PascalCase name per field; serde
    // field aliases expand into duplicate entries for wmi's struct deserializer.
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Output {
        error_code: u32,
        low_limit: Option<u32>,
        mode: Option<String>,
        profile: Option<String>,
        source: Option<String>,
    }

    let connection = WMIConnection::with_namespace_path(r"ROOT\WMI")?;
    let instances: Vec<AsusManagement> =
        connection.raw_query("SELECT * FROM ASUSManagement WHERE Active = TRUE")?;
    let instance = instances
        .first()
        .ok_or("No active ASUSManagement instance")?;
    let output: Output = connection.exec_instance_method::<AsusManagement, _>(
        &instance.path,
        "GetFanPolicy",
        Input { fan_type },
    )?;
    if output.error_code != 0 {
        return Err(format!("GetFanPolicy returned ErrorCode={}", output.error_code).into());
    }
    Ok(FanPolicy {
        error_code: output.error_code,
        low_limit: output.low_limit,
        mode: output.mode,
        profile: output.profile,
        source: output.source,
    })
}

fn sensor_command() -> Result<Command, String> {
    collector_command(include_str!("sensors.ps1"))
}

fn collector_command(script: &str) -> Result<Command, String> {
    let shell =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(shell);
    command
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        // Windows PowerShell 5.1 needs its own built-in modules even under pwsh 7.
        .env_remove("PSModulePath")
        .env_remove("MDC_SENSOR_ARCHIVE")
        .env(
            "MDC_FAN_PROFILES",
            serde_json::to_string(PROFILES).map_err(|e| e.to_string())?,
        )
        .args(["-NoProfile", "-NonInteractive", "-Command", script]);
    Ok(command)
}

fn sensors() -> Result<Sensors, String> {
    let output = sensor_command()?.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    parse_sensors(&output.stdout)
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
            [i, p @ 40..=100] if PROFILES.iter().any(|p| p.allows(i)) => Ok(Self::Duty(i, p)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid fan request",
            )),
        }
    }
    /// The wire format only identifies a slot. Bind it to this sample before dispatch.
    pub fn validate(self, sensors: &Sensors) -> io::Result<Self> {
        let command = Self::decode(self.encode())?;
        if let Self::Duty(i, _) = command
            && !sensors.can_control(i)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Fan is read-only",
            ));
        }
        Ok(command)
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
        report.sensors = parse_sensors(line?.as_bytes());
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
        let Ok(sample) = &report.sensors else { break };
        let Ok(command) = request.validate(sample) else {
            break;
        };
        let [i, p] = command.encode();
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
    fn powershell_collects_only_profile_controls_and_forgets_previous_samples() {
        // Run the real collector functions under Windows PowerShell with in-memory
        // hardware. Exclude both the DLL loader and the actual control loop.
        let script = include_str!("sensors.ps1");
        let functions = &script
            [script.find("    $units =").unwrap()..script.find("    $controls = @{}").unwrap()];
        let mock = r#"
        $computer = [pscustomobject]@{ Hardware=@() }
        $principal = [pscustomobject]@{}
        $principal | Add-Member ScriptMethod IsInRole { $true }
        $controls = @{}
        $chip = [pscustomobject]@{ Name='Nuvoton NCT6701D'; Sensors=@() }
        $chip | Add-Member ScriptMethod Update {}
        foreach ($i in 0..6) {
            $chip.Sensors += [pscustomobject]@{ SensorType='Control'; Control=1; Identifier="/lpc/nct6701d/0/control/$i" }
        }
        $board = [pscustomobject]@{ HardwareType='Motherboard'; Name='tx gaming b860m wifi'; SubHardware=@($chip) }
        $board | Add-Member ScriptMethod Update {}
        $computer.Hardware = @($board)
        if (((Read-Sample).controls -join ',') -ne '0,1,2,3,6') { throw 'Unexpected controls' }
        $board.Name += ' II'
        if ((Read-Sample).controls.Count -or $controls.Count) { throw 'Stale controls' }
        $board.Name = 'ASUS TX GAMING B860M WIFI'
        $chip.Name = 'Other'
        if ((Read-Sample).controls.Count -or $controls.Count) { throw 'Wrong chip' }
        $chip.Name = 'Nuvoton NCT6798D'
        $chip.Sensors = @()
        foreach ($i in 0..6) {
            $chip.Sensors += [pscustomobject]@{ SensorType='Control'; Control=1; Identifier="/lpc/nct6798d/0/control/$i" }
        }
        $board.Name = 'tuf gaming b660m-plus wifi d4'
        if (((Read-Sample).controls -join ',') -ne '0,1,3,4,5') { throw 'Unexpected B660M controls' }
        $board.Name = 'ASUS TX GAMING B860M WIFI'
        if ((Read-Sample).controls.Count -or $controls.Count) { throw 'Cross-board chip leak' }
        "#;
        let out = collector_command(&format!(
            "$ErrorActionPreference='Stop'\n{functions}\n{mock}"
        ))
        .unwrap()
        .output()
        .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn request_cannot_address_unknown_channels_or_unsafe_duty() {
        assert!(FanCommand::decode([7, 100]).is_err());
        assert!(FanCommand::decode([0, 39]).is_err());
        assert!(FanCommand::decode([0, 101]).is_err());
        for cmd in [
            FanCommand::Automatic,
            FanCommand::Duty(5, 40),
            FanCommand::Duty(6, 40),
            FanCommand::Duty(0, 100),
        ] {
            assert_eq!(FanCommand::decode(cmd.encode()).unwrap(), cmd);
        }
    }

    #[test]
    fn tuf_b660m_names_follow_lhm_ids_and_only_independent_controls_survive() {
        let channels: Vec<_> = (0..7)
            .rev()
            .map(|i| {
                serde_json::json!({
                    "chip": "Nuvoton NCT6798D", "id": format!("/lpc/nct6798d/0/fan/{i}"),
                    "name": format!("Fan #{}", i + 1), "unit": "RPM", "value": (i + 1) * 100
                })
            })
            .collect();
        let raw = serde_json::json!({
            "motherboard": "ASUS TUF GAMING B660M-PLUS WIFI D4",
            "elevated": true,
            "cpu_package_c": 42.0,
            "channels": channels,
            "controls": [0, 1, 2, 3, 4, 5, 6]
        });
        let sample = parse_sensors(raw.to_string().as_bytes()).unwrap();
        assert_eq!(sample.controls, [0, 1, 3, 4, 5]);
        let expected = [
            "Chassis Fan 1",
            "CPU Fan",
            "CPU OPT Fan",
            "Chassis Fan 2",
            "Chassis Fan 3",
            "AIO Pump",
            "Fan #7",
        ];
        for (i, name) in expected.iter().enumerate() {
            let c = sample.fan(i).unwrap();
            assert_eq!(c.name, *name);
            assert_eq!(
                fan_headers("TUF GAMING B660M-PLUS WIFI D4").unwrap()[i].unwrap_or("Fan #7"),
                *name
            );
        }
        assert_eq!(sample.monitor_fans().count(), 6);
        assert!(
            sample
                .monitor_fans()
                .all(|c| c.id != "/lpc/nct6798d/0/fan/6")
        );
        for i in [0, 1, 3, 4, 5] {
            assert!(FanCommand::Duty(i, 60).validate(&sample).is_ok());
        }
        for i in [2, 6] {
            assert!(FanCommand::Duty(i, 60).validate(&sample).is_err());
        }
        assert!(fan_headers("TUF GAMING B660M-PLUS WIFI").is_none());
    }

    #[test]
    fn tx_names_follow_lhm_ids_and_only_independent_controls_survive() {
        let channels: Vec<_> = (0..7)
            .rev()
            .map(|i| {
                serde_json::json!({
                    "chip": "Nuvoton NCT6701D", "id": format!("/lpc/nct6701d/0/fan/{i}"),
                    "name": format!("Fan #{}", i + 1), "unit": "RPM", "value": i * 100
                })
            })
            .collect();
        let raw = serde_json::json!({
            "motherboard":"ASUS TX GAMING B860M WIFI","elevated":true,
            "channels":channels, "controls":[0,1,2,3,4,5,6]
        });
        let mut sample = parse_sensors(raw.to_string().as_bytes()).unwrap();
        assert_eq!(sample.controls, [0, 1, 2, 3, 6]);
        sample.controls.remove(1);
        sample.apply_fan_profile();
        assert_eq!(sample.controls, [0, 2, 3, 6]);
        let expected = [
            "Chassis Fan 1",
            "CPU Fan",
            "Chassis Fan 2",
            "Chassis Fan 3",
            "Fan #5",
            "CPU Optional Fan",
            "AIO Pump",
        ];
        for (i, name) in expected.iter().enumerate() {
            let c = sample.fan(i).unwrap();
            assert_eq!(c.name, *name);
            assert_eq!(c.value, (i * 100) as f32);
            assert_eq!(
                fan_headers("TX GAMING B860M WIFI").unwrap()[i].unwrap_or("Fan #5"),
                *name
            );
        }
        assert!(fan_headers("TX GAMING B860M WIFI II").is_none());
    }

    #[test]
    fn fan_profile_requires_exact_model_chip_device_and_rpm() {
        let mut sample = parse_sensors(br#"{
            "motherboard":"ASUS TX GAMING B860M WIFI II","elevated":false,
            "channels":[{"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/1","name":"Original","unit":"RPM","value":920}]
        }"#).unwrap();
        assert!(sample.fan(1).is_none());
        assert_eq!(sample.channels[0].name, "Original");
        sample.motherboard = "TX GAMING B860M WIFI".into();
        for (chip, id, unit) in [
            ("Nuvoton NCT6701D", "/gpu-nvidia/0/fan/1", "RPM"),
            ("Nuvoton NCT6701D", "/lpc/nct6701d/1/fan/1", "RPM"),
            ("Nuvoton NCT6701D", "/lpc/nct6701d/0/fan/10", "RPM"),
            ("Other", "/lpc/nct6701d/0/fan/1", "RPM"),
            ("Nuvoton NCT6701D", "/lpc/nct6701d/0/fan/1", "%"),
        ] {
            let c = &mut sample.channels[0];
            c.chip = chip.into();
            c.id = id.into();
            c.unit = unit.into();
            sample.apply_fan_profile();
            assert!(sample.fan(1).is_none());
            assert_eq!(sample.channels[0].name, "Original");
        }
    }

    #[test]
    fn unknown_boards_keep_real_readings_but_cannot_replay_legacy_controls() {
        let mut s = parse_sensors(br#"{
            "motherboard":"Other","elevated":true,"cpu_package_c":42,
            "controls":[1],"applied":[1,80],"channels":[
              {"chip":"ITE","id":"/lpc/it/0/fan/10","name":"Case","unit":"RPM","value":0},
              {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/1","name":"Original","unit":"RPM","value":920},
              {"chip":"GPU","id":"/gpu-amd/0/fan/1","name":"GPU","unit":"RPM","value":800}]
        }"#).unwrap();
        assert!(s.controls.is_empty() && s.applied.is_none());
        assert_eq!(
            s.monitor_fans()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["Case", "Original"]
        );
        s.controls = vec![1];
        let duty = FanCommand::Duty(1, 60);
        assert!(duty.validate(&s).is_err());
        assert!(FanCommand::Automatic.validate(&s).is_ok());
        s.motherboard = " tx gaming b860m wifi ".into();
        assert!(duty.validate(&s).is_ok());
        s.channels[1].value = 0.;
        assert!(duty.validate(&s).is_err());
        s.channels[1].value = 920.;
        s.channels[1].chip = "Other".into();
        assert!(duty.validate(&s).is_err());
        s.apply_fan_profile();
        assert!(s.controls.is_empty());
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
