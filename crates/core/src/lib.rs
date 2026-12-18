//! Hardware monitoring, capability detection and explicit device controls.

#[cfg(windows)]
pub mod board;
#[cfg(windows)]
pub mod config;
#[cfg(windows)]
pub mod dfu;
#[cfg(windows)]
pub mod dram;
#[cfg(windows)]
pub mod probe;
#[cfg(windows)]
pub mod rgb;
#[cfg(windows)]
pub mod uf2;

// Both the collector and the SMBus loader trust the manifest built into this
// binary. The installed application never reads hashes from the install folder.
#[cfg(windows)]
const LHM_MANIFEST: &str = include_str!("../../../vendor/LibreHardwareMonitor/manifest.json");

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};
use serde::Serialize;
use sysinfo::{Disks, MINIMUM_CPU_UPDATE_INTERVAL, System};

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub timestamp_ms: u128,
    pub cpu_model: String,
    pub logical_cpus: usize,
    pub cpu_usage_percent: f32,
    /// Highest reported clock among logical CPUs in this sample.
    pub cpu_max_reported_mhz: Option<u64>,
    pub memory: Capacity,
    pub disks: Result<Vec<Volume>, String>,
    pub nvidia_gpu_0: Result<Gpu, String>,
}

#[derive(Debug, Serialize)]
pub struct Capacity {
    pub used_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Volume {
    pub mount: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub read_bytes_since_refresh: u64,
    pub written_bytes_since_refresh: u64,
}

#[derive(Debug, Serialize)]
pub struct Gpu {
    pub name: Option<String>,
    pub usage_percent: Option<u32>,
    pub temperature_c: Option<u32>,
    pub power_w: Option<f64>,
    pub graphics_clock_mhz: Option<u32>,
    pub memory_clock_mhz: Option<u32>,
    pub memory: Option<Capacity>,
    pub fan_0_percent: Option<u32>,
    pub fan_0_rpm: Option<u32>,
}

fn read_gpu(nvml: &Nvml) -> Result<Gpu, String> {
    let gpu = nvml.device_by_index(0).map_err(|e| e.to_string())?;
    Ok(Gpu {
        name: gpu.name().ok(),
        usage_percent: gpu.utilization_rates().ok().map(|rates| rates.gpu),
        temperature_c: gpu.temperature(TemperatureSensor::Gpu).ok(),
        power_w: gpu.power_usage().ok().map(|mw| f64::from(mw) / 1000.0),
        graphics_clock_mhz: gpu.clock_info(Clock::Graphics).ok(),
        memory_clock_mhz: gpu.clock_info(Clock::Memory).ok(),
        memory: gpu.memory_info().ok().map(|m| Capacity {
            used_bytes: m.used,
            total_bytes: m.total,
        }),
        fan_0_percent: gpu.fan_speed(0).ok(),
        fan_0_rpm: gpu.fan_speed_rpm(0).ok(),
    })
}

/// Lightweight native NVIDIA GPU temperature reader via NVML.
/// Used by the background fan controller to avoid LHM GPU/D3D counter polling when UI is closed.
pub struct NvmlTempReader {
    nvml: Nvml,
    device_count: u32,
}

impl NvmlTempReader {
    pub fn init() -> Option<Self> {
        let nvml = Nvml::init().ok()?;
        let device_count = nvml.device_count().ok().filter(|&n| n > 0)?;
        Some(Self { nvml, device_count })
    }

    /// Read the hottest valid NVIDIA GPU core temperature and its adapter name.
    pub fn max_temp_c(&self) -> Option<(String, f32)> {
        let mut best: Option<(String, f32)> = None;
        for idx in 0..self.device_count {
            let Ok(dev) = self.nvml.device_by_index(idx) else {
                continue;
            };
            let Ok(temp) = dev.temperature(TemperatureSensor::Gpu) else {
                continue;
            };
            let t = temp as f32;
            if t > 0. && t < 120. && best.as_ref().is_none_or(|(_, max)| t > *max) {
                let name = dev.name().unwrap_or_else(|_| "NVIDIA GPU".into());
                best = Some((name, t));
            }
        }
        best
    }
}

/// Reuse the same monitor so CPU load and disk I/O use consecutive readings.
pub struct Monitor {
    system: System,
    last_cpu_refresh: Instant,
    disks: Result<Disks, String>,
    nvml: Result<Nvml, String>,
}

impl Monitor {
    pub fn new() -> Result<Self, sysinfo::Error> {
        let mut system = System::new()?;
        system.refresh_cpu_usage();
        Ok(Self {
            system,
            last_cpu_refresh: Instant::now(),
            disks: Disks::new_with_refreshed_list().map_err(|e| e.to_string()),
            nvml: Nvml::init().map_err(|e| e.to_string()),
        })
    }

    /// Blocks until sysinfo has a long enough interval for a CPU usage sample.
    pub fn snapshot(&mut self) -> Snapshot {
        std::thread::sleep(
            MINIMUM_CPU_UPDATE_INTERVAL.saturating_sub(self.last_cpu_refresh.elapsed()),
        );
        self.system.refresh_cpu_all();
        self.last_cpu_refresh = Instant::now();
        self.system.refresh_memory();
        let cpus = self.system.cpus();
        let disks = self.disks.as_mut().map_err(|e| e.clone()).map(|disks| {
            disks.refresh(true);
            disks
                .iter()
                .map(|disk| {
                    let io = disk.usage();
                    Volume {
                        mount: disk.mount_point().display().to_string(),
                        total_bytes: disk.total_space(),
                        available_bytes: disk.available_space(),
                        read_bytes_since_refresh: io.read_bytes,
                        written_bytes_since_refresh: io.written_bytes,
                    }
                })
                .collect()
        });
        Snapshot {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            cpu_model: cpus.first().map_or("", |cpu| cpu.brand()).trim().to_owned(),
            logical_cpus: cpus.len(),
            cpu_usage_percent: self.system.global_cpu_usage(),
            cpu_max_reported_mhz: cpus
                .iter()
                .map(|cpu| cpu.frequency())
                .max()
                .filter(|&mhz| mhz > 0),
            memory: Capacity {
                used_bytes: self.system.used_memory(),
                total_bytes: self.system.total_memory(),
            },
            disks,
            nvidia_gpu_0: self.nvml.as_ref().map_err(Clone::clone).and_then(read_gpu),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_backends_preserve_cpu_and_memory() {
        let mut monitor = Monitor::new().unwrap();
        monitor.nvml = Err("NVML unavailable".into());
        monitor.disks = Err("disk access denied".into());
        let sample = monitor.snapshot();
        assert!(sample.logical_cpus > 0);
        assert!(sample.memory.total_bytes > 0);
        assert!(sample.memory.used_bytes <= sample.memory.total_bytes);
        assert_eq!(sample.nvidia_gpu_0.unwrap_err(), "NVML unavailable");
        assert_eq!(sample.disks.unwrap_err(), "disk access denied");
    }
}
