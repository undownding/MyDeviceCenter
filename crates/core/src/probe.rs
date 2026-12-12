//! Windows capability checks. No fan methods or HID reports are sent.

use hidapi::HidApi;
use serde::{Deserialize, Serialize};
use wmi::{WMIConnection, WMIResult};

#[derive(Debug, Serialize)]
pub struct Report {
    pub system: Result<SystemInfo, String>,
    pub pawn_io_driver_state: Result<Option<String>, String>,
    pub asus_get_fan_policy_inputs: Result<Vec<String>, String>,
    pub asus_active_instance: Result<bool, String>,
    pub hid_interfaces: Result<Vec<HidInterface>, String>,
    pub lighting_service_active: Result<bool, String>,
    pub ghub_service_active: Result<bool, String>,
    pub lamparray_service_active: Result<bool, String>,
    pub windows_dynamic_lighting_active: Result<bool, String>,
}

#[derive(Debug, Serialize)]
pub struct SystemInfo {
    pub board: Option<String>,
    pub bios: Option<String>,
    pub memory_rgb: Option<crate::dram::MemoryInfo>,
    pub memory_mt_s: Option<u32>,
    pub external_clock_mhz: Option<u32>,
}

fn system_info() -> WMIResult<SystemInfo> {
    #[derive(Deserialize)]
    struct Board {
        #[serde(rename = "Product")]
        product: Option<String>,
    }
    #[derive(Deserialize)]
    struct Bios {
        #[serde(rename = "SMBIOSBIOSVersion")]
        version: Option<String>,
    }
    #[derive(Deserialize)]
    struct Dimm {
        #[serde(rename = "ConfiguredClockSpeed")]
        speed: Option<u32>,
        #[serde(rename = "PartNumber")]
        part: Option<String>,
    }
    #[derive(Deserialize)]
    struct Processor {
        #[serde(rename = "ExtClock")]
        clock: Option<u32>,
    }
    let wmi = WMIConnection::new()?;
    let external_clock_mhz = wmi
        .raw_query::<Processor>("SELECT ExtClock FROM Win32_Processor")
        .ok()
        .and_then(|cpus| {
            cpus.into_iter()
                .find_map(|cpu| cpu.clock.filter(|v| *v > 0))
        });
    let boards: Vec<Board> = wmi.raw_query("SELECT Product FROM Win32_BaseBoard")?;
    let bios: Vec<Bios> = wmi.raw_query("SELECT SMBIOSBIOSVersion FROM Win32_BIOS")?;
    let memory: Vec<Dimm> =
        wmi.raw_query("SELECT ConfiguredClockSpeed, PartNumber FROM Win32_PhysicalMemory")?;
    Ok(SystemInfo {
        external_clock_mhz,
        board: boards.into_iter().find_map(|b| b.product),
        bios: bios.into_iter().find_map(|b| b.version),
        memory_rgb: crate::dram::preview(
            &memory
                .iter()
                .map(|d| d.part.as_deref().unwrap_or_default())
                .collect::<Vec<_>>(),
        ),
        memory_mt_s: memory
            .into_iter()
            .filter_map(|d| d.speed)
            .filter(|v| *v > 0)
            .min(),
    })
}

#[derive(Debug, Serialize)]
pub struct HidInterface {
    pub device: &'static str,
    pub vid_pid: String,
    pub usage_page: String,
    pub usage: String,
}

impl HidInterface {
    pub fn is_aura_board(&self) -> bool {
        self.device == "ASUS Aura"
    }
}

pub fn run() -> Report {
    let wmi = WMIConnection::with_namespace_path(r"ROOT\WMI").map_err(|e| e.to_string());
    let (inputs, active) = match wmi {
        Ok(connection) => (
            fan_policy_inputs(&connection).map_err(|e| e.to_string()),
            has_active_instance(&connection).map_err(|e| e.to_string()),
        ),
        Err(error) => (Err(error.clone()), Err(error)),
    };
    Report {
        system: system_info().map_err(|e| e.to_string()),
        pawn_io_driver_state: driver_state().map_err(|e| e.to_string()),
        asus_get_fan_policy_inputs: inputs,
        asus_active_instance: active,
        hid_interfaces: hid_interfaces().map_err(|e| e.to_string()),
        lighting_service_active: crate::rgb::lighting_service_active().map_err(|e| e.to_string()),
        ghub_service_active: crate::rgb::logitech::ghub_service_active().map_err(|e| e.to_string()),
        lamparray_service_active: crate::rgb::logitech::lamparray_service_active()
            .map_err(|e| e.to_string()),
        windows_dynamic_lighting_active: crate::rgb::logitech::windows_dynamic_lighting_active()
            .map_err(|e| e.to_string()),
    }
}

fn driver_state() -> WMIResult<Option<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Driver {
        state: String,
    }
    let drivers: Vec<Driver> = WMIConnection::new()?
        .raw_query("SELECT State FROM Win32_SystemDriver WHERE Name = 'PawnIO'")?;
    Ok(drivers.into_iter().next().map(|d| d.state))
}

fn fan_policy_inputs(connection: &WMIConnection) -> WMIResult<Vec<String>> {
    let class = connection.get_object("ASUSManagement")?;
    match class.get_method("GetFanPolicy")? {
        Some(signature) => signature.list_properties(),
        None => Ok(Vec::new()),
    }
}

fn has_active_instance(connection: &WMIConnection) -> WMIResult<bool> {
    connection
        .exec_query("SELECT Active FROM ASUSManagement WHERE Active = TRUE")?
        .next()
        .transpose()
        .map(|instance| instance.is_some())
}

/// Refresh only the USB inventory without repeating the system and driver queries.
pub fn hid_interfaces() -> hidapi::HidResult<Vec<HidInterface>> {
    let api = HidApi::new()?;
    Ok(api
        .device_list()
        .filter_map(|info| {
            let (vid, pid) = (info.vendor_id(), info.product_id());
            let device = match (vid, pid) {
                _ if crate::rgb::aura_mainboard(vid, pid, info.usage_page(), info.usage()) => {
                    "ASUS Aura"
                }
                (0x046a, 0x01bc) => "CHERRY MX 1.1 TKL",
                (0x046d, 0xc35b) => "Logitech PRO X TKL RAPID",
                _ => return None,
            };
            Some(HidInterface {
                device,
                vid_pid: format!("{vid:04X}:{pid:04X}"),
                usage_page: format!("0x{:04X}", info.usage_page()),
                usage: format!("0x{:04X}", info.usage()),
            })
        })
        .collect())
}
