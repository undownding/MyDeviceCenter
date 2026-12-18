//! Match inventory before loading a controller. Only a verified SMBus and
//! protocol-specific discovery can produce a writable session.
mod crucial;
mod ene;
mod profiles;
mod smbus;

use crate::rgb::{self, MutexHandle, SMBUS_LOCK_TIMEOUT_MS};
use profiles::{PROFILES, Profile};
use smbus::Smbus;
use std::{io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub [u8; 3]);
impl Color {
    pub fn parse(value: &str) -> Option<Self> {
        if value.len() != 6 || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(value, 16).ok()?.to_be_bytes();
        Some(Self([r, g, b]))
    }
    pub fn hex(self) -> String {
        let [r, g, b] = self.0;
        format!("{r:02X}{g:02X}{b:02X}")
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, PartialEq, Eq)]
pub struct MemoryInfo {
    pub name: &'static str,
    pub count: usize,
    pub leds: u8,
}

/// A passive WMI match is only a preview. The service repeats all checks.
pub fn preview(parts: &[&str]) -> Option<MemoryInfo> {
    profiles::select(parts).map(|p| p.info)
}

pub fn modules() -> impl Iterator<Item = &'static str> {
    PROFILES.iter().enumerate().filter_map(|(i, p)| {
        let module = p.controller.module;
        (!PROFILES[..i]
            .iter()
            .any(|other| other.controller.module == module))
        .then_some(module)
    })
}

trait Protocol: Sync {
    fn detect(&self, bus: &dyn Smbus, info: MemoryInfo, log: &mut dyn io::Write) -> io::Result<()> {
        self.discover(bus, info, log).map(|_| ())
    }
    fn prepare(&self, _: &dyn Smbus, _: MemoryInfo, _: &mut dyn io::Write) -> io::Result<()> {
        Ok(())
    }
    fn discover(
        &self,
        bus: &dyn Smbus,
        info: MemoryInfo,
        log: &mut dyn io::Write,
    ) -> io::Result<Vec<u8>>;
    fn show(
        &self,
        bus: &dyn Smbus,
        devices: &[u8],
        colors: &[Color],
        initialize: bool,
    ) -> io::Result<()>;
}

fn installed_profile() -> io::Result<&'static Profile> {
    #[derive(serde::Deserialize)]
    struct Dimm {
        #[serde(rename = "PartNumber")]
        part: String,
    }
    let wmi = wmi::WMIConnection::new().map_err(io::Error::other)?;
    let dimms: Vec<Dimm> = wmi
        .raw_query("SELECT PartNumber FROM Win32_PhysicalMemory")
        .map_err(io::Error::other)?;
    let parts = dimms.iter().map(|d| d.part.as_str()).collect::<Vec<_>>();
    profiles::select(&parts).ok_or_else(|| io::Error::other("内存型号或数量未适配"))
}

fn discover(
    profile: &Profile,
    pci: u32,
    bus: &dyn Smbus,
    log: &mut dyn io::Write,
) -> io::Result<Vec<u8>> {
    verify_controller(profile, pci)?;
    let id = format!("{:04X}:{:04X}", pci as u16, pci >> 16);
    writeln!(log, "{} PCI {id}", profile.controller.name)?;
    let devices = profile.protocol.discover(bus, profile.info, log)?;
    if devices.is_empty()
        || devices.len() != profile.info.count
        || devices
            .iter()
            .enumerate()
            .any(|(i, a)| devices[..i].contains(a))
    {
        return Err(io::Error::other("内存灯控地址重复或数量不符"));
    }
    Ok(devices)
}

fn verify_controller(profile: &Profile, pci: u32) -> io::Result<()> {
    if profile.pci_ids.contains(&pci) {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "SMBus 控制器 {:04X}:{:04X} 与目标配置不匹配",
        pci as u16,
        pci >> 16
    )))
}

fn with_bus<T>(
    resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
    log: &mut dyn io::Write,
    action: impl FnOnce(&'static Profile, u32, Box<dyn Smbus>, &mut dyn io::Write) -> io::Result<T>,
) -> io::Result<(T, MutexHandle)> {
    let profile = installed_profile()?;
    let controller = profile.controller;
    let path = resolve(controller.module)?;
    rgb::available()?;
    let mutex = MutexHandle::smbus()?;
    // Hold the single SMBus lock continuously across controller open, verification, and action.
    let output = {
        let _guard = mutex
            .lock(SMBUS_LOCK_TIMEOUT_MS)
            .map_err(|e| io::Error::new(e.kind(), format!("SMBus 互斥锁。{e}")))?;
        let (pci, bus) = (controller.open)(&path, controller)
            .map_err(|e| io::Error::other(format!("无法载入 {} 模块。{e}", controller.name)))?;
        rgb::available()?;
        // No protocol initialization is allowed before the PCI allowlist check.
        verify_controller(profile, pci)?;
        action(profile, pci, bus, log)?
    };
    Ok((output, mutex))
}

fn connect(
    resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
    log: &mut dyn io::Write,
) -> io::Result<Memory> {
    let ((profile, bus, devices), mutex) = with_bus(resolve, log, |profile, pci, bus, log| {
        profile.protocol.prepare(&*bus, profile.info, log)?;
        let devices = discover(profile, pci, &*bus, log)?;
        Ok((profile, bus, devices))
    })?;
    Ok(Memory {
        profile,
        bus,
        devices,
        initialized: false,
        smbus_mutex: Some(mutex),
    })
}

pub struct Memory {
    profile: &'static Profile,
    bus: Box<dyn Smbus>,
    devices: Vec<u8>,
    initialized: bool,
    smbus_mutex: Option<MutexHandle>,
}

impl Memory {
    pub fn open(resolve: impl FnOnce(&str) -> io::Result<PathBuf>) -> io::Result<Self> {
        connect(resolve, &mut io::sink())
    }
    /// Explicit control diagnostics, including boot-time address allocation.
    pub fn open_with_log(
        resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
        log: &mut impl io::Write,
    ) -> io::Result<Self> {
        connect(resolve, log)
    }
    pub fn info(&self) -> MemoryInfo {
        self.profile.info
    }

    pub fn show(&mut self, color: Color) -> io::Result<()> {
        self.show_frame(&vec![color; self.info().leds as usize])
    }
    pub fn show_frame(&mut self, colors: &[Color]) -> io::Result<()> {
        if colors.len() != self.info().leds as usize {
            return Err(io::Error::other("内存灯珠数量与配置不符"));
        }
        let mutex = match self.smbus_mutex.as_ref() {
            Some(m) => m,
            None => self.smbus_mutex.insert(MutexHandle::smbus()?),
        };
        let _guard = mutex.lock(SMBUS_LOCK_TIMEOUT_MS)?;
        rgb::available()?;
        self.profile
            .protocol
            .show(&*self.bus, &self.devices, colors, !self.initialized)?;
        self.initialized = true;
        Ok(())
    }
}

/// Inspection may select registers, but never changes colors, modes or addresses.
pub fn probe(
    resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
    log: &mut impl io::Write,
) -> io::Result<()> {
    with_bus(resolve, log, |profile, pci, bus, log| {
        writeln!(
            log,
            "{} PCI {:04X}:{:04X}",
            profile.controller.name,
            pci as u16,
            pci >> 16
        )?;
        profile.protocol.detect(&*bus, profile.info, log)
    })
    .map(|((), _)| ())
}

/// Service inventory uses the same strictly read-only path as diagnostics.
pub fn detect(resolve: impl FnOnce(&str) -> io::Result<PathBuf>) -> io::Result<()> {
    probe(resolve, &mut io::sink())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_requires_the_exact_installed_kit() {
        let part = "AX5U6400C3232G-DBROG";
        let info = preview(&[part, " AX5U6400C3232G-DBROG "]).unwrap();
        assert_eq!((info.count, info.leds), (2, 8));
        for parts in [&[][..], &[part], &[part, "other"], &[part, part, part]] {
            assert!(preview(parts).is_none());
        }
        assert!(modules().any(|m| m == "SmbusI801.bin"));
    }

    struct NoAccess;
    #[test]
    fn ballistix_profile_is_isolated_from_xpg_and_other_controllers() {
        let part = "BL16G32C16U4BL.16FE";
        let p = profiles::select(&[part, part]).unwrap();
        assert_eq!((p.info.count, p.info.leds), (2, 8));
        assert!(preview(&[part]).is_none());
        assert!(preview(&[part, "AX5U6400C3232G-DBROG"]).is_none());
        assert!(discover(p, 0x7f23_8086, &NoAccess, &mut io::sink()).is_err());
    }
    impl Smbus for NoAccess {
        fn read_byte(&self, _: u8, _: u8) -> io::Result<u8> {
            panic!("unexpected read")
        }
        fn write_byte(&self, _: u8, _: u8, _: u8) -> io::Result<()> {
            panic!("unexpected byte write")
        }
        fn write_word(&self, _: u8, _: u8, _: u16) -> io::Result<()> {
            panic!("unexpected word write")
        }
    }

    #[test]
    fn wrong_controller_is_rejected_before_any_bus_transfer() {
        let p = profiles::select(&["AX5U6400C3232G-DBROG"; 2]).unwrap();
        let err = discover(p, 0x7f24_8086, &NoAccess, &mut io::sink()).unwrap_err();
        assert!(err.to_string().contains("8086:7F24"));
    }

    #[test]
    fn malformed_frame_is_rejected_before_hardware_access() {
        let mut memory = Memory {
            profile: &PROFILES[0],
            bus: Box::new(NoAccess),
            devices: vec![0x71, 0x72],
            initialized: false,
            smbus_mutex: None,
        };
        assert!(memory.show_frame(&[]).is_err());
        assert!(!memory.initialized);
    }
}
