//! Only reviewed combinations of DIMMs, SMBus controllers and protocols are eligible.
use super::{
    MemoryInfo, Protocol,
    crucial::Crucial,
    ene::EneV1V2,
    smbus::{Controller, I801_CONTROLLER},
};

pub(super) struct Profile {
    pub part: &'static str,
    pub info: MemoryInfo,
    pub controller: &'static Controller,
    pub pci_ids: &'static [u32],
    pub protocol: &'static dyn Protocol,
}

pub(super) const PROFILES: &[Profile] = &[
    Profile {
        part: "AX5U6400C3232G-DBROG",
        info: MemoryInfo {
            name: "XPG DDR5 · ENE",
            count: 2,
            leds: 8,
        },
        controller: &I801_CONTROLLER,
        pci_ids: &[0x7f23_8086],
        protocol: &EneV1V2 {
            firmware: b"AUDA0-E6K5-0101",
            zone: 0x05,
        },
    },
    Profile {
        part: "BL16G32C16U4BL.16FE",
        info: MemoryInfo {
            name: "Crucial Ballistix DDR4",
            count: 2,
            leds: 8,
        },
        controller: &I801_CONTROLLER,
        pci_ids: &[0x7aa3_8086],
        protocol: &Crucial,
    },
];

pub(super) fn select(parts: &[&str]) -> Option<&'static Profile> {
    let mut matches = PROFILES.iter().filter(|p| {
        !parts.is_empty()
            && parts.len() == p.info.count
            && parts.iter().all(|part| part.trim() == p.part)
    });
    let profile = matches.next()?;
    matches.next().is_none().then_some(profile)
}
