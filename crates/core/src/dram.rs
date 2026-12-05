//! Match inventory before loading a controller. Only a verified SMBus and
//! protocol-specific discovery can produce a writable session.
mod ene;
mod profiles;
mod smbus;

use crate::rgb::{self, Lease};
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
    let id = format!("{:04X}:{:04X}", pci as u16, pci >> 16);
    if !profile.pci_ids.contains(&pci) {
        return Err(io::Error::other(format!(
            "SMBus 控制器 {id} 与目标配置不匹配"
        )));
    }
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

fn connect(
    resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
    log: &mut dyn io::Write,
) -> io::Result<Memory> {
    let profile = installed_profile()?;
    let controller = profile.controller;
    let path = resolve(controller.module)?;
    rgb::available()?;
    let _lease = Lease::smbus().map_err(|e| io::Error::other(format!("SMBus 互斥锁。{e}")))?;
    let (pci, bus) = (controller.open)(&path, controller)
        .map_err(|e| io::Error::other(format!("无法载入 {} 模块。{e}", controller.name)))?;
    rgb::available()?;
    let devices = discover(profile, pci, &*bus, log)?;
    Ok(Memory {
        profile,
        bus,
        devices,
        initialized: false,
    })
}

pub struct Memory {
    profile: &'static Profile,
    bus: Box<dyn Smbus>,
    devices: Vec<u8>,
    initialized: bool,
}

impl Memory {
    pub fn open(resolve: impl FnOnce(&str) -> io::Result<PathBuf>) -> io::Result<Self> {
        connect(resolve, &mut io::sink())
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
        let _lease = Lease::smbus()?;
        rgb::available()?;
        self.profile
            .protocol
            .show(&*self.bus, &self.devices, colors, !self.initialized)?;
        self.initialized = true;
        Ok(())
    }
}

/// Protocol discovery may select registers, but never changes colors or modes.
pub fn probe(
    resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
    log: &mut impl io::Write,
) -> io::Result<()> {
    connect(resolve, log).map(|_| ())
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
        };
        assert!(memory.show_frame(&[]).is_err());
        assert!(!memory.initialized);
    }
}
