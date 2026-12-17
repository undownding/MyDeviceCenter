//! Board diagnostics and bounded, session-only control via the verified LHM package.

use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use wmi::WMIConnection;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Report {
    pub fan_type: u8,
    pub fan_policy: Result<FanPolicy, String>,
    pub sensors: Result<Sensors, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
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

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Sensors {
    pub elevated: bool,
    pub cpu_package_c: Option<f32>,
    pub motherboard: String,
    pub channels: Vec<Channel>,
    #[serde(default)]
    pub controls: Vec<u8>,
    #[serde(default)]
    pub fan_pwms: Vec<(u8, f32)>,
    #[serde(default)]
    pub applied: Option<[u8; 2]>,
    #[serde(default)]
    pub applied_fans: Vec<[u8; 2]>,
    #[serde(default)]
    pub control_error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Channel {
    pub chip: String,
    pub id: String,
    pub name: String,
    pub unit: String,
    pub value: f32,
}

mod config;
mod profiles;
pub use config::{
    ChannelConfig, Curve, FanConfig, PRESETS, TEMPS, controlled_duty, effective_temp, interpolate,
    load_config, preset, save_config, service_config_path,
};
use profiles::PROFILES;
pub use profiles::{FanHeaders, FanProfile, fan_headers, fan_profile};

/// Compiled candidates for diagnostics. Live control still requires a matching sample.
pub fn fan_profiles() -> &'static [FanProfile] {
    PROFILES
}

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
            && self.controls.iter().filter(|&&slot| slot == i).count() == 1
            && fan_profile(&self.motherboard).is_some_and(|p| p.allows(i))
            && self.cpu_package_c.is_some_and(|t| t > 0. && t < 120.)
            && self
                .fan(i as usize)
                .is_some_and(|c| c.value.is_finite() && c.value > 0.)
    }

    pub fn fan_pwm(&self, index: usize) -> Option<f32> {
        let profile = fan_profile(&self.motherboard)?;
        if index >= profile.headers.len() {
            return None;
        }
        self.fan_pwms
            .iter()
            .find(|&&(i, v)| i as usize == index && v.is_finite() && (0. ..=100.).contains(&v))
            .map(|&(_, v)| v)
    }

    pub fn applied_duty(&self, index: u8) -> Option<u8> {
        self.applied_fans
            .iter()
            .find(|a| a[0] == index)
            .map(|a| a[1])
            .or_else(|| self.applied.filter(|a| a[0] == index).map(|a| a[1]))
    }

    pub fn motherboard_temp_c(&self) -> Option<f32> {
        let profile = fan_profile(&self.motherboard)?;
        let id = profile.motherboard_temp()?;
        let mut matches = self
            .channels
            .iter()
            .filter(|c| c.chip == profile.chip && c.id == id && c.unit == "C");
        let t = matches.next()?.value;
        (matches.next().is_none() && t.is_finite() && t > 0. && t < 120.).then_some(t)
    }

    /// Effective GPU core temperature for fan control.
    /// Prefers discrete GPUs when both an integrated GPU (e.g. Ryzen/Intel iGPU) and a discrete
    /// GPU are present, falling back to integrated GPU readings on iGPU-only systems.
    pub fn gpu_temp_c(&self) -> Option<f32> {
        let mut discrete_max: Option<f32> = None;
        let mut any_max: Option<f32> = None;
        for c in &self.channels {
            if !c.id.starts_with("/gpu-")
                || c.unit != "C"
                || c.name != "GPU Core"
                || !c.value.is_finite()
                || c.value <= 0.
                || c.value >= 120.
            {
                continue;
            }
            any_max = Some(any_max.map_or(c.value, |cur| cur.max(c.value)));
            if !is_integrated_gpu(c) {
                discrete_max = Some(discrete_max.map_or(c.value, |cur| cur.max(c.value)));
            }
        }
        discrete_max.or(any_max)
    }

    // Recheck older service reports too. Never infer write access from a matching chip alone.
    pub fn apply_fan_profile(&mut self) {
        let Some(profile) = fan_profile(&self.motherboard) else {
            self.controls.clear();
            self.fan_pwms.clear();
            self.applied = None;
            self.applied_fans.clear();
            return;
        };
        for channel in &mut self.channels {
            if let Some(i) = profile.fan_index(channel)
                && let Some(name) = profile.headers[i]
            {
                name.clone_into(&mut channel.name);
            }
        }
        let mut seen = [0usize; 256];
        for &i in &self.controls {
            seen[i as usize] += 1;
        }
        self.controls.retain(|&i| {
            seen[i as usize] == 1
                && profile.allows(i)
                && self
                    .channels
                    .iter()
                    .filter(|c| profile.fan_index(c) == Some(i as usize))
                    .count()
                    == 1
        });
        self.fan_pwms.retain(|&(i, v)| {
            (i as usize) < profile.headers.len() && v.is_finite() && (0. ..=100.).contains(&v)
        });
        self.applied_fans.retain(|a| self.controls.contains(&a[0]));
        self.applied = self
            .applied
            .filter(|a| self.controls.contains(&a[0]))
            .or_else(|| self.applied_fans.first().copied());
    }
}

fn contains_token(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn is_integrated_gpu(channel: &Channel) -> bool {
    if channel.id.starts_with("/gpu-nvidia/") {
        return false;
    }
    if channel.id.starts_with("/gpu-intel-integrated/") {
        return true;
    }
    let lower = channel.chip.trim().to_ascii_lowercase();
    if channel.id.starts_with("/gpu-intel/") {
        return lower.contains("uhd graphics")
            || lower.contains("hd graphics")
            || lower.contains("iris")
            || lower == "intel(r) graphics"
            || lower == "intel graphics"
            || lower == "intel(r) arc(tm) graphics"
            || lower == "intel arc graphics";
    }
    if channel.id.starts_with("/gpu-amd/") {
        if [
            "rx vega 3",
            "rx vega 6",
            "rx vega 8",
            "rx vega 10",
            "rx vega 11",
        ]
        .iter()
        .any(|token| contains_token(&lower, token))
        {
            return true;
        }
        if contains_token(&lower, "rx")
            || contains_token(&lower, "pro")
            || contains_token(&lower, "radeon vii")
        {
            return false;
        }
        return lower == "amd radeon(tm) graphics"
            || lower == "amd radeon graphics"
            || lower == "radeon(tm) graphics"
            || lower == "radeon graphics"
            || [
                "vega 3", "vega 6", "vega 7", "vega 8", "vega 9", "vega 10", "vega 11",
            ]
            .iter()
            .any(|token| contains_token(&lower, token))
            || [
                "610m", "660m", "680m", "740m", "760m", "780m", "880m", "890m",
            ]
            .iter()
            .any(|token| contains_token(&lower, token));
    }
    false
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

const SENSORS_EXE: &str = "mdc-sensors.exe";

fn resolve_sensors_exe(allow_build_fallback: bool) -> Result<std::path::PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name(SENSORS_EXE);
        if sibling.is_file() {
            crate::config::reject_reparse_point(&sibling).map_err(|e| e.to_string())?;
            return Ok(sibling);
        }
    }
    if allow_build_fallback && let Some(built) = option_env!("MDC_SENSORS_BUILD_EXE") {
        let path = std::path::PathBuf::from(built);
        if path.is_file() {
            crate::config::reject_reparse_point(&path).map_err(|e| e.to_string())?;
            return Ok(path);
        }
    }
    Err(format!(
        "缺少传感器采集程序 {SENSORS_EXE}，请重新运行安装包"
    ))
}

fn collector_command(exe: &std::path::Path) -> Result<Command, String> {
    crate::config::reject_reparse_point(exe).map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .env_remove("MDC_SENSOR_LIBS")
        .env_remove("MDC_COLLECT_MODE")
        .env("MDC_SENSOR_MANIFEST", crate::LHM_MANIFEST)
        .env(
            "MDC_FAN_PROFILES",
            serde_json::to_string(PROFILES).map_err(|e| e.to_string())?,
        );
    Ok(command)
}

fn sensors() -> Result<Sensors, String> {
    let exe = resolve_sensors_exe(true)?;
    let output = collector_command(&exe)?
        .arg("--once")
        .env("MDC_COLLECT_MODE", CollectMode::full().wire_flags())
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    parse_sensors(&output.stdout)
}

/// Dynamic collection mode sent to the sensor collector on every heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectMode {
    /// Desktop UI is connected: emit full display channels, query WMI fan_policy,
    /// and poll memory temperatures at reduced frequency.
    pub ui_connected: bool,
    /// Enable LHM GPU polling (UI open, or fan curve needs GPU temp without NVML).
    pub gpu_needed: bool,
    /// Enable LHM Memory (DRAM) temperature polling (UI open only).
    pub memory_needed: bool,
}

impl CollectMode {
    pub const fn full() -> Self {
        Self {
            ui_connected: true,
            gpu_needed: true,
            memory_needed: true,
        }
    }

    pub fn wire_flags(self) -> String {
        format!(
            "u={},g={},m={}",
            u8::from(self.ui_connected),
            u8::from(self.gpu_needed),
            u8::from(self.memory_needed),
        )
    }
}

impl Default for CollectMode {
    fn default() -> Self {
        Self::full()
    }
}

/// Response returned by the `watch` host callback on each tick.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WatchTick {
    pub command: FanCommand,
    pub mode: CollectMode,
}

/// Session-only software PWM targets for one or more verified motherboard slots.
/// Any previously controlled slot omitted from `Duties` is returned to automatic
/// motherboard control. The helper never receives a script, path or raw register.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FanCommand {
    #[default]
    Automatic,
    Duties(Vec<[u8; 2]>),
}
impl FanCommand {
    pub fn duty(i: u8, p: u8) -> Self {
        Self::Duties(vec![[i, p]])
    }
    pub fn decode(entries: Vec<[u8; 2]>) -> io::Result<Self> {
        if entries.is_empty() {
            return Ok(Self::Automatic);
        }
        if entries.len() > 32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid fan request",
            ));
        }
        let mut seen = Vec::with_capacity(entries.len());
        for &[i, p] in &entries {
            if p > 100 || !PROFILES.iter().any(|prof| prof.allows(i)) || seen.contains(&i) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid fan request",
                ));
            }
            seen.push(i);
        }
        Ok(Self::Duties(entries))
    }
    /// The wire format only identifies slots. Bind them to this sample before dispatch.
    pub fn validate(self, sensors: &Sensors) -> io::Result<Self> {
        let command = Self::decode(self.encode())?;
        if let Self::Duties(ref entries) = command
            && entries.iter().any(|&[i, _]| !sensors.can_control(i))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Fan is read-only",
            ));
        }
        Ok(command)
    }
    pub fn encode(&self) -> Vec<[u8; 2]> {
        match self {
            Self::Automatic => Vec::new(),
            Self::Duties(entries) => entries.clone(),
        }
    }
    fn wire_line(&self) -> String {
        match self {
            Self::Automatic => "255,0".into(),
            Self::Duties(entries) if entries.is_empty() => "255,0".into(),
            Self::Duties(entries) => entries
                .iter()
                .map(|[i, p]| format!("{i},{p}"))
                .collect::<Vec<_>>()
                .join(";"),
        }
    }
    fn wire_line_with_mode(&self, mode: CollectMode) -> String {
        format!("{}|{}", self.wire_line(), mode.wire_flags())
    }
}

/// Keep one LHM session open. Dropping the input pipe also stops the collector
/// if its parent process exits unexpectedly.
pub fn watch(
    libs: &std::path::Path,
    current_mode: impl Fn() -> CollectMode,
    mut publish: impl FnMut(&mut Report) -> Option<WatchTick>,
) -> io::Result<()> {
    let initial_mode = current_mode();
    let mut last_policy = initial_mode.ui_connected.then(std::time::Instant::now);
    let mut report = Report {
        fan_type: 0,
        fan_policy: if initial_mode.ui_connected {
            fan_policy(0).map_err(|e| e.to_string())
        } else {
            Err("后台控扇模式未查询风扇策略".into())
        },
        sensors: Err("Waiting for sensors".into()),
    };
    let exe = resolve_sensors_exe(false).map_err(io::Error::other)?;
    let mut child = collector_command(&exe)
        .map_err(io::Error::other)?
        .env("MDC_SENSOR_LIBS", libs)
        .env("MDC_COLLECT_MODE", initial_mode.wire_flags())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next_sample = std::time::Instant::now();
    for line in lines {
        report.sensors = parse_sensors(line?.as_bytes());
        let mode_now = current_mode();
        if mode_now.ui_connected && last_policy.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            report.fan_policy = fan_policy(0).map_err(|e| e.to_string());
            last_policy = Some(std::time::Instant::now());
        }
        // Request fresh feedback immediately before writing to the collector.
        std::thread::sleep(next_sample.saturating_duration_since(std::time::Instant::now()));
        next_sample = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let Some(tick) = publish(&mut report) else {
            break;
        };
        let Ok(sample) = &report.sensors else { break };
        let Ok(command) = tick.command.validate(sample) else {
            break;
        };
        writeln!(input, "{}", command.wire_line_with_mode(tick.mode))?;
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
    fn collector_loads_the_vendored_assemblies_and_rejects_a_bad_digest() {
        let exe = std::path::Path::new(env!("MDC_SENSORS_BUILD_EXE"));
        let libs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/LibreHardwareMonitor/libs")
            .canonicalize()
            .unwrap();
        let mut command = collector_command(exe).unwrap();
        command.arg("--verify-loader").env("MDC_SENSOR_LIBS", libs);
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let result = command
            .env(
                "MDC_SENSOR_MANIFEST",
                r#"{"libraries":[{"name":"LibreHardwareMonitorLib.dll","sha256":"00"}]}"#,
            )
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("SHA-256 mismatch"));
    }

    #[test]
    fn collector_self_test_verifies_profiles_controls_on_demand_gating_and_json_schema() {
        let exe = std::path::Path::new(env!("MDC_SENSORS_BUILD_EXE"));
        let libs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/LibreHardwareMonitor/libs")
            .canonicalize()
            .unwrap();
        let out = collector_command(exe)
            .unwrap()
            .arg("--self-test")
            .env("MDC_SENSOR_LIBS", libs)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<_> = stdout.lines().collect();
        assert_eq!(lines.len(), 3);
        let first = parse_sensors(lines[0].as_bytes()).unwrap();
        assert_eq!(first.applied_fans, [[0, 5], [1, 35], [2, 20], [6, 80]]);
        assert_eq!(first.fan_pwm(0), Some(30.0));
        assert_eq!(first.motherboard_temp_c(), Some(28.0));
        assert_eq!(first.gpu_temp_c(), Some(64.0));

        let second = parse_sensors(lines[1].as_bytes()).unwrap();
        assert_eq!(second.applied_fans, [[1, 50]]);
        assert_eq!(second.gpu_temp_c(), None);

        let third = parse_sensors(lines[2].as_bytes()).unwrap();
        assert!(third.applied_fans.is_empty());
        assert_eq!(third.gpu_temp_c(), Some(64.0));
    }

    #[test]
    fn collect_mode_wire_format_is_compact_and_unambiguous() {
        let headless = CollectMode {
            ui_connected: false,
            gpu_needed: false,
            memory_needed: false,
        };
        assert_eq!(headless.wire_flags(), "u=0,g=0,m=0");
        assert_eq!(
            FanCommand::Automatic.wire_line_with_mode(headless),
            "255,0|u=0,g=0,m=0"
        );
        assert_eq!(
            FanCommand::Duties(vec![[0, 5], [1, 40]]).wire_line_with_mode(CollectMode::full()),
            "0,5;1,40|u=1,g=1,m=1"
        );
    }

    #[test]
    fn collector_watchdog_times_out_when_parent_pipe_stays_open_silent() {
        let exe = std::path::Path::new(env!("MDC_SENSORS_BUILD_EXE"));
        let mut child = collector_command(exe)
            .unwrap()
            .args(["--test-watchdog", "400"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Keep stdin open and silent to simulate a stalled-but-alive parent process.
        let _keep_stdin_open = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut ready = String::new();
        stdout.read_line(&mut ready).unwrap();
        assert_eq!(ready.trim(), "READY");

        let start = std::time::Instant::now();
        let mut result_line = String::new();
        stdout.read_line(&mut result_line).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(result_line.trim(), "TIMEOUT");
        assert!(
            elapsed >= std::time::Duration::from_millis(300)
                && elapsed < std::time::Duration::from_secs(3),
            "Watchdog did not time out promptly: {elapsed:?}"
        );

        // Process must exit cleanly even while the parent still holds the stdin pipe open.
        let status = child.wait().unwrap();
        assert!(status.success());
        drop(_keep_stdin_open);
    }

    #[test]
    fn gpu_temp_prefers_discrete_gpu_over_igpu_and_falls_back_on_igpu_only_systems() {
        // Real LHM Intel iGPU identifier (/gpu-intel-integrated/) 55C + NVIDIA RTX 4080 43C -> 43C.
        let intel_igpu_plus_nv: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"Intel(R) UHD Graphics 770","id":"/gpu-intel-integrated/0/temperature/0","name":"GPU Core","unit":"C","value":55.0},
                {"chip":"NVIDIA GeForce RTX 4080","id":"/gpu-nvidia/0/temperature/0","name":"GPU Core","unit":"C","value":43.0}
            ]
        }))
        .unwrap();
        assert_eq!(intel_igpu_plus_nv.gpu_temp_c(), Some(43.0));

        // Ryzen iGPU (54C) + NVIDIA RTX 4080 (43C): fan control uses discrete RTX 4080 (43C).
        let ryzen_plus_nv: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"AMD Radeon(TM) Graphics","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":54.0},
                {"chip":"NVIDIA GeForce RTX 4080","id":"/gpu-nvidia/0/temperature/0","name":"GPU Core","unit":"C","value":43.0}
            ]
        }))
        .unwrap();
        assert_eq!(ryzen_plus_nv.gpu_temp_c(), Some(43.0));

        // Intel UHD iGPU (/gpu-intel-integrated/, 52C) + AMD Radeon RX 7900 XTX (48C) -> 48C.
        let intel_plus_amd: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"Intel(R) UHD Graphics 770","id":"/gpu-intel-integrated/0/temperature/0","name":"GPU Core","unit":"C","value":52.0},
                {"chip":"AMD Radeon RX 7900 XTX","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":48.0}
            ]
        }))
        .unwrap();
        assert_eq!(intel_plus_amd.gpu_temp_c(), Some(48.0));

        // Intel Arc A770 dGPU (/gpu-intel/, 46C) + Intel UHD iGPU (/gpu-intel-integrated/, 55C) -> 46C.
        let intel_arc_dgpu: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"Intel(R) UHD Graphics 770","id":"/gpu-intel-integrated/0/temperature/0","name":"GPU Core","unit":"C","value":55.0},
                {"chip":"Intel(R) Arc(TM) A770 Graphics","id":"/gpu-intel/0/temperature/0","name":"GPU Core","unit":"C","value":46.0}
            ]
        }))
        .unwrap();
        assert_eq!(intel_arc_dgpu.gpu_temp_c(), Some(46.0));

        // Ryzen 2000G/3000G RX Vega 11 iGPU (60C) + NVIDIA RTX 3060 (45C): prefers discrete RTX 3060.
        let vega_igpu_plus_nv: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"AMD Radeon(TM) RX Vega 11 Graphics","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":60.0},
                {"chip":"NVIDIA GeForce RTX 3060","id":"/gpu-nvidia/0/temperature/0","name":"GPU Core","unit":"C","value":45.0}
            ]
        }))
        .unwrap();
        assert_eq!(vega_igpu_plus_nv.gpu_temp_c(), Some(45.0));

        // Hotter Radeon iGPU (75C) + cooler discrete RX Vega 64 (48C): must pick RX Vega 64 (48C),
        // proving `rx vega 6` token boundary does not misclassify RX Vega 64 as integrated.
        let radeon_igpu_plus_vega64: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"AMD Radeon(TM) Graphics","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":75.0},
                {"chip":"AMD Radeon RX Vega 64","id":"/gpu-amd/1/temperature/0","name":"GPU Core","unit":"C","value":48.0}
            ]
        }))
        .unwrap();
        assert_eq!(radeon_igpu_plus_vega64.gpu_temp_c(), Some(48.0));

        // Hotter Intel UHD 630 (/gpu-intel-integrated/, 70C) + cooler RX Vega 64 (48C) -> 48C,
        // and UHD 630 (52C) + hotter RX Vega 64 (68C) -> 68C.
        let uhd_plus_vega64: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"Intel(R) UHD Graphics 630","id":"/gpu-intel-integrated/0/temperature/0","name":"GPU Core","unit":"C","value":70.0},
                {"chip":"AMD Radeon RX Vega 64","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":48.0}
            ]
        }))
        .unwrap();
        assert_eq!(uhd_plus_vega64.gpu_temp_c(), Some(48.0));

        let uhd_cooler_vega64: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"Intel(R) UHD Graphics 630","id":"/gpu-intel-integrated/0/temperature/0","name":"GPU Core","unit":"C","value":52.0},
                {"chip":"AMD Radeon RX Vega 64","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":68.0}
            ]
        }))
        .unwrap();
        assert_eq!(uhd_cooler_vega64.gpu_temp_c(), Some(68.0));

        // iGPU-only systems (AMD 780M and Intel UHD 770): fall back to iGPU temperature cleanly.
        let amd_igpu_only: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"AMD Radeon(TM) 780M Graphics","id":"/gpu-amd/0/temperature/0","name":"GPU Core","unit":"C","value":58.0}
            ]
        }))
        .unwrap();
        assert_eq!(amd_igpu_only.gpu_temp_c(), Some(58.0));

        let intel_igpu_only: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "channels": [
                {"chip":"Intel(R) UHD Graphics 770","id":"/gpu-intel-integrated/0/temperature/0","name":"GPU Core","unit":"C","value":51.0}
            ]
        }))
        .unwrap();
        assert_eq!(intel_igpu_only.gpu_temp_c(), Some(51.0));
    }

    #[test]
    fn named_profiles_gate_presets_on_feedback_model_and_lhm_label() {
        let board = "Gigabyte B650 AORUS ELITE AX";
        let mut sample = parse_sensors(serde_json::json!({
            "motherboard": board,"elevated":true,"cpu_package_c":85,"controls":[0,1,2,3,4,5],
            "channels":[
                {"chip":"ITE IT8689E","id":"/lpc/it8689e/0/fan/0","name":"CPU Fan","unit":"RPM","value":950},
                {"chip":"ITE IT8689E","id":"/lpc/it8689e/0/fan/1","name":"Fan #2","unit":"RPM","value":1000},
                {"chip":"ITE IT8689E","id":"/lpc/it8689e/0/fan/2","name":"System Fan #2","unit":"RPM","value":0},
                {"chip":"ITE IT8689E","id":"/lpc/it8689e/1/fan/3","name":"System Fan #3","unit":"RPM","value":570},
                {"chip":"ITE IT8689E","id":"/lpc/it8689e/0/fan/4","name":"System Fan #4 / Pump","unit":"RPM","value":2400},
                {"chip":"ITE IT8689E","id":"/lpc/it8689e/0/temperature/0","name":"System","unit":"C","value":38}
            ]
        }).to_string().as_bytes()).unwrap();
        assert_eq!(sample.controls, [0, 2]);
        assert_eq!(sample.motherboard_temp_c(), Some(38.));
        let mut config = FanConfig {
            all_active: true,
            ..Default::default()
        };
        assert_eq!(config.evaluate(&sample, None), FanCommand::Automatic);
        config.motherboard = Some(board.into());
        assert_eq!(config.evaluate(&sample, None), FanCommand::duty(0, 100));
        sample.motherboard = "Gigabyte B650 AORUS ELITE AX V2".into();
        assert_eq!(config.evaluate(&sample, None), FanCommand::Automatic);
        sample.motherboard = board.into();
        sample.channels[0].name = "CPU Optional Fan".into();
        assert_eq!(config.evaluate(&sample, None), FanCommand::Automatic);
    }

    #[test]
    fn request_cannot_address_unknown_channels_or_unsafe_duty() {
        assert!(FanCommand::decode(vec![[7, 100]]).is_err());
        assert!(FanCommand::decode(vec![[0, 101]]).is_err());
        assert!(FanCommand::decode(vec![[255, 1]]).is_err());
        assert!(FanCommand::decode(vec![[0, 50], [0, 60]]).is_err());
        for cmd in [
            FanCommand::Automatic,
            FanCommand::duty(0, 0),
            FanCommand::duty(1, 15),
            FanCommand::Duties(vec![[0, 35], [1, 50], [2, 20], [6, 80]]),
            FanCommand::Duties(vec![[4, 50], [5, 100]]),
            FanCommand::duty(6, 40),
            FanCommand::duty(0, 100),
        ] {
            assert_eq!(FanCommand::decode(cmd.encode()).unwrap(), cmd);
        }
        assert_eq!(FanCommand::Automatic.wire_line(), "255,0");
        assert_eq!(
            FanCommand::Duties(vec![[0, 5], [1, 40], [6, 80]]).wire_line(),
            "0,5;1,40;6,80"
        );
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
            assert!(FanCommand::duty(i, 60).validate(&sample).is_ok());
        }
        for i in [2, 6] {
            assert!(FanCommand::duty(i, 60).validate(&sample).is_err());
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
        let duty = FanCommand::duty(1, 60);
        assert!(duty.clone().validate(&s).is_err());
        assert!(FanCommand::Automatic.validate(&s).is_ok());
        s.motherboard = " tx gaming b860m wifi ".into();
        assert!(duty.clone().validate(&s).is_ok());
        s.channels[1].value = 0.;
        assert!(duty.clone().validate(&s).is_err());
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
                channels:vec![],controls:vec![],fan_pwms:vec![],applied:None,applied_fans:vec![],control_error:None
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
    fn motherboard_temperature_tracks_the_registered_board_profile() {
        for (model, chip, device) in [
            (
                "ASUS TX GAMING B860M WIFI",
                "Nuvoton NCT6701D",
                "/lpc/nct6701d/0",
            ),
            (
                "ASUS TUF GAMING B660M-PLUS WIFI D4",
                "Nuvoton NCT6798D",
                "/lpc/nct6798d/0",
            ),
        ] {
            let raw = serde_json::json!({
                "motherboard": model,
                "elevated": true,
                "cpu_package_c": 42.0,
                "channels": [{
                    "chip": chip, "id": format!("{device}/temperature/2"),
                    "name": "Temperature #2", "unit": "C", "value": 28.0,
                }],
            });
            let mut sample = parse_sensors(raw.to_string().as_bytes()).unwrap();
            assert_eq!(sample.motherboard_temp_c(), Some(28.0));
            sample.channels[0].name = "System".into();
            sample.channels.push(sample.channels[0].clone());
            assert_eq!(sample.motherboard_temp_c(), None);
            sample.channels.pop();
            sample.channels[0].id = format!("{device}/temperature/1");
            assert_eq!(sample.motherboard_temp_c(), None);
            sample.channels[0].id = format!("{device}/temperature/2");
            sample.channels[0].name = "Motherboard".into();
            sample.channels[0].chip = "Other chip".into();
            assert_eq!(sample.motherboard_temp_c(), None);
            sample.channels[0].chip = chip.into();
            sample.channels[0].unit = "V".into();
            assert_eq!(sample.motherboard_temp_c(), None);
        }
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
