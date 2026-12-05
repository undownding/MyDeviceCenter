//! Ballistix uses its own Micron protocol, not the XPG ENE color layout.
use super::{Color, MemoryInfo, Protocol, smbus::Smbus};
use std::io;

const ADDRESSES: [u8; 8] = [0x39, 0x3a, 0x3b, 0x3c, 0x20, 0x21, 0x22, 0x23];
const FIRMWARE: &[u8; 16] = b"Sep 01 2020\x0014:4";

fn write(bus: &dyn Smbus, addr: u8, reg: u16, value: u8) -> io::Result<()> {
    bus.write_word(addr, 0, reg.swap_bytes())?;
    bus.write_byte(addr, 1, value)
        .map_err(|e| io::Error::other(format!("内存 0x{addr:02X} 写入 0x{reg:04X} 失败。{e}")))
}

fn read(bus: &dyn Smbus, addr: u8, reg: u16) -> io::Result<u8> {
    bus.write_word(addr, 0, reg.swap_bytes())?;
    bus.read_byte(addr, 0x81)
}

fn text(bus: &dyn Smbus, addr: u8, start: u16) -> io::Result<[u8; 16]> {
    let mut bytes = [0; 16];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = read(bus, addr, start + i as u16)?;
    }
    Ok(bytes)
}

const SHARED: u8 = 0x27;

fn absent(error: &io::Error) -> bool {
    error.raw_os_error() == Some(433)
}

// A previous attempt may have assigned both addresses but failed its final
// check. A retry must not accept that same ambiguous bus state.
fn require_shared_absent(bus: &dyn Smbus) -> io::Result<()> {
    match bus.read_byte(SHARED, 0xa0) {
        Err(e) if absent(&e) => Ok(()),
        _ => Err(io::Error::other("共享地址仍有响应或无法确认，未发送颜色")),
    }
}

fn identify(bus: &dyn Smbus, addr: u8) -> io::Result<String> {
    for i in 0..16 {
        let actual = bus.read_byte(addr, 0xa0 + i)?;
        if actual != i {
            return Err(io::Error::other(format!(
                "签名 0x{:02X} 不匹配，收到 0x{actual:02X}",
                0xa0 + i
            )));
        }
    }
    let mut micron = false;
    for reg in [0x1025, 0x1030] {
        let bytes = text(bus, addr, reg)?;
        if bytes.split(|b| *b == 0).next() == Some(b"Micron".as_slice()) {
            micron = true;
            break;
        }
    }
    if !micron {
        return Err(io::Error::other("Micron 厂商标识不匹配"));
    }
    let version = text(bus, addr, 0x1000)?;
    if &version != FIRMWARE {
        return Err(io::Error::other(format!(
            "Micron 固件 {:?} 未适配",
            String::from_utf8_lossy(&version)
        )));
    }
    Ok(format!("{:?}", String::from_utf8_lossy(&version)))
}

fn scan(bus: &dyn Smbus, log: &mut dyn io::Write) -> io::Result<Vec<u8>> {
    let mut devices = Vec::new();
    for addr in ADDRESSES {
        match identify(bus, addr) {
            Ok(version) => {
                let mode = read(bus, addr, 0x820f)?;
                let mut channels = [[0; 8]; 3];
                for (channel, base) in [0x8300, 0x8340, 0x8380].into_iter().enumerate() {
                    for (i, byte) in channels[channel].iter_mut().enumerate() {
                        *byte = read(bus, addr, base + i as u16)?;
                    }
                }
                writeln!(
                    log,
                    "0x{addr:02X} Micron 固件 {version} 模式 0x{mode:02X} R/G/B={channels:02X?}"
                )?;
                devices.push(addr);
            }
            Err(e) => writeln!(log, "0x{addr:02X} {e}")?,
        }
        log.flush()?;
    }
    Ok(devices)
}

fn check_count(devices: &[u8], info: MemoryInfo) -> io::Result<()> {
    if devices.len() == info.count {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "识别到 {} 条 Micron 灯控设备，预期 {} 条；未发送颜色",
        devices.len(),
        info.count
    )))
}

pub(super) struct Crucial;
impl Protocol for Crucial {
    fn detect(&self, bus: &dyn Smbus, info: MemoryInfo, log: &mut dyn io::Write) -> io::Result<()> {
        let devices = scan(bus, log)?;
        if devices.len() == info.count {
            return require_shared_absent(bus);
        }
        if devices.len() > info.count {
            return check_count(&devices, info);
        }
        let version = identify(bus, SHARED).map_err(|e| {
            io::Error::other(format!(
                "独立地址仅识别到 {} 条内存，共享地址 0x27 未匹配。{e}",
                devices.len()
            ))
        })?;
        // Detection can recognize the installed kit at its boot address without
        // changing it. Only an explicit Apply may allocate individual addresses.
        writeln!(
            log,
            "0x27 Micron 固件 {version}；型号和控制器已匹配，待应用灯效时分配独立地址；本次未重映射"
        )
    }

    fn prepare(
        &self,
        bus: &dyn Smbus,
        info: MemoryInfo,
        log: &mut dyn io::Write,
    ) -> io::Result<()> {
        let devices = scan(bus, log)?;
        if devices.len() == info.count {
            return require_shared_absent(bus);
        }
        if devices.len() > info.count {
            return check_count(&devices, info);
        }
        identify(bus, SHARED)?;
        let missing = info.count - devices.len();
        let mut free = Vec::new();
        for addr in ADDRESSES {
            // Any responding slave, including an unknown signature, is occupied.
            // Only PawnIO's explicit no-device response permits allocation.
            match bus.read_byte(addr, 0xa0) {
                Ok(_) => {}
                Err(e) if absent(&e) => free.push(addr),
                Err(e) => {
                    return Err(io::Error::other(format!(
                        "无法确认 0x{addr:02X} 是否空闲，未初始化。{e}"
                    )));
                }
            }
        }
        if free.len() < missing {
            return Err(io::Error::other(
                "没有足够的空闲 Ballistix 灯控地址，未初始化",
            ));
        }
        let mut assigned = devices.len();
        for slot in 0..4 {
            // Empty slots do not consume an address. There may be only enough
            // free slaves for the installed DIMMs, not all four selectors.
            let addr = free[assigned - devices.len()];
            identify(bus, SHARED)?;
            // The Micron selector spans four slots, not the installed DIMM
            // count. An empty selector leaves the proposed address absent.
            // Never infer this selector from WMI or write SPD/save commands.
            write(bus, SHARED, 0x82ee, slot as u8)?;
            write(bus, SHARED, 0x82ef, addr << 1)?;
            write(bus, SHARED, 0x82f0, 0xf0)?;
            std::thread::sleep(std::time::Duration::from_millis(1));
            match bus.read_byte(addr, 0xa0) {
                Err(e) if absent(&e) => {
                    writeln!(
                        log,
                        "Micron 选择值 {slot} 未出现于 0x{addr:02X}，继续检查下一槽位"
                    )?;
                    continue;
                }
                Err(e) => {
                    return Err(io::Error::other(format!(
                        "分配后无法检查 0x{addr:02X}，未发送颜色。{e}"
                    )));
                }
                Ok(_) => {}
            }
            identify(bus, addr).map_err(|e| {
                io::Error::other(format!("地址 0x{addr:02X} 分配后验证失败，未发送颜色。{e}"))
            })?;
            assigned += 1;
            writeln!(log, "Micron 选择值 {slot} 已分配并验证 0x{addr:02X}")?;
            log.flush()?;
            if assigned == info.count {
                break;
            }
        }
        if assigned != info.count {
            return Err(io::Error::other(format!(
                "检查四个槽位选择值后仅确认 {assigned} 条 Micron 灯控，预期 {} 条，未发送颜色",
                info.count
            )));
        }
        require_shared_absent(bus)
    }

    fn discover(
        &self,
        bus: &dyn Smbus,
        info: MemoryInfo,
        log: &mut dyn io::Write,
    ) -> io::Result<Vec<u8>> {
        let devices = scan(bus, log)?;
        check_count(&devices, info)?;
        Ok(devices)
    }

    fn show(
        &self,
        bus: &dyn Smbus,
        devices: &[u8],
        colors: &[Color],
        initialize: bool,
    ) -> io::Result<()> {
        if colors.len() != 8 {
            return Err(io::Error::other("Ballistix 需要 8 颗灯珠的颜色"));
        }
        for &addr in devices {
            if initialize {
                // Seed all effect colors before selecting static mode. The Micron
                // command 0x82F0=0xF0 is reserved for prepare, never color frames.
                for (i, Color([r, g, b])) in colors.iter().copied().enumerate() {
                    for (reg, value) in [
                        (0x82e9, 1 << i),
                        (0x82ea, 0),
                        (0x82eb, 0),
                        (0x82ec, 0),
                        (0x82ed, r),
                        (0x82ee, g),
                        (0x82ef, b),
                        (0x82f0, 1),
                    ] {
                        write(bus, addr, reg, value)?;
                    }
                }
                for (reg, value) in [(0x820f, 0xcf), (0x82ee, 0), (0x82ef, 0x10), (0x82f0, 0x84)] {
                    write(bus, addr, reg, value)?;
                }
            }
            // Micron uses planar R/G/B, unlike XPG's interleaved R/B/G.
            // Select each register explicitly instead of relying on auto-increment.
            for (channel, base) in [0x8300, 0x8340, 0x8380].into_iter().enumerate() {
                for (i, color) in colors.iter().enumerate() {
                    write(bus, addr, base + i as u16, color.0[channel])?;
                }
            }
            if initialize {
                // Sep 2020 firmware reads 0x820F as zero even when static mode
                // is visibly active. Verify all 24 live color bytes instead;
                // this command register cannot confirm the current mode.
                for (channel, base) in [0x8300, 0x8340, 0x8380].into_iter().enumerate() {
                    for (i, color) in colors.iter().enumerate() {
                        let reg = base + i as u16;
                        if read(bus, addr, reg)? != color.0[channel] {
                            return Err(io::Error::other(format!(
                                "内存 0x{addr:02X} 颜色 0x{reg:04X} 回读不匹配"
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "crucial_boot_tests.rs"]
mod boot_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    struct Mock {
        devices: Vec<u8>,
        firmware: [u8; 16],
        micron: bool,
        signature: bool,
        second_marker: bool,
        mismatch: bool,
        pointers: RefCell<BTreeMap<u8, u16>>,
        writes: RefCell<Vec<(u8, u16, u8)>>,
    }
    impl Default for Mock {
        fn default() -> Self {
            Self {
                devices: vec![0x39, 0x3a],
                firmware: *FIRMWARE,
                micron: true,
                signature: true,
                second_marker: false,
                mismatch: false,
                pointers: RefCell::default(),
                writes: RefCell::default(),
            }
        }
    }
    impl Smbus for Mock {
        fn read_byte(&self, addr: u8, cmd: u8) -> io::Result<u8> {
            assert!(ADDRESSES.contains(&addr));
            if !self.devices.contains(&addr) {
                return Err(io::Error::other("no device"));
            }
            if (0xa0..=0xaf).contains(&cmd) {
                return Ok(if self.signature { cmd - 0xa0 } else { 0xff });
            }
            assert_eq!(cmd, 0x81);
            let reg = self.pointers.borrow()[&addr];
            Ok(match reg {
                0x1000..=0x100f => self.firmware[(reg - 0x1000) as usize],
                0x820f => 0,
                0x1025..=0x103f => {
                    let start = if self.second_marker { 0x1030 } else { 0x1025 };
                    if self.micron && (start..start + 6).contains(&reg) {
                        b"Micron"[(reg - start) as usize]
                    } else {
                        0
                    }
                }
                0x8300 if self.mismatch => 0,
                _ => self
                    .writes
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(a, r, _)| (*a, *r) == (addr, reg))
                    .map_or(0, |(_, _, value)| *value),
            })
        }
        fn write_word(&self, addr: u8, cmd: u8, value: u16) -> io::Result<()> {
            assert!(self.devices.contains(&addr));
            assert!(self.signature);
            assert_eq!(cmd, 0);
            self.pointers.borrow_mut().insert(addr, value.swap_bytes());
            Ok(())
        }
        fn write_byte(&self, addr: u8, cmd: u8, value: u8) -> io::Result<()> {
            assert_eq!(cmd, 1);
            let reg = self.pointers.borrow()[&addr];
            assert!(
                matches!(reg, 0x82e9..=0x82f0 | 0x820f | 0x8300..=0x8307 | 0x8340..=0x8347 | 0x8380..=0x8387)
            );
            if reg == 0x82f0 {
                assert!(matches!(value, 1 | 0x84));
            }
            self.writes.borrow_mut().push((addr, reg, value));
            Ok(())
        }
    }
    const INFO: MemoryInfo = MemoryInfo {
        name: "Ballistix",
        count: 2,
        leds: 8,
    };

    #[test]
    fn discovery_requires_the_verified_pair_and_never_changes_lighting() {
        for second_marker in [false, true] {
            let bus = Mock {
                second_marker,
                ..Default::default()
            };
            assert_eq!(
                Crucial.discover(&bus, INFO, &mut io::sink()).unwrap(),
                [0x39, 0x3a]
            );
            assert!(bus.writes.borrow().is_empty());
        }
        for bus in [
            Mock {
                signature: false,
                ..Default::default()
            },
            Mock {
                micron: false,
                ..Default::default()
            },
            Mock {
                firmware: [0; 16],
                ..Default::default()
            },
            Mock {
                devices: vec![0x39],
                ..Default::default()
            },
            Mock {
                devices: vec![0x39, 0x3a, 0x3b],
                ..Default::default()
            },
        ] {
            assert!(Crucial.discover(&bus, INFO, &mut io::sink()).is_err());
            assert!(bus.writes.borrow().is_empty());
        }
    }

    #[test]
    fn frames_use_micron_planar_colors_and_only_initialize_once() {
        let bus = Mock::default();
        let colors = std::array::from_fn::<_, 8, _>(|i| Color([i as u8 + 1, 42, 99]));
        Crucial.show(&bus, &[0x39, 0x3a], &colors, true).unwrap();
        bus.writes.borrow_mut().clear();
        Crucial.show(&bus, &[0x39, 0x3a], &colors, false).unwrap();
        let writes = bus.writes.borrow();
        assert_eq!(writes.len(), 48);
        for addr in [0x39, 0x3a] {
            for (i, color) in colors.iter().enumerate() {
                for (channel, base) in [0x8300, 0x8340, 0x8380].into_iter().enumerate() {
                    assert!(writes.contains(&(addr, base + i as u16, color.0[channel])));
                }
            }
        }
    }

    #[test]
    fn malformed_frame_and_failed_readback_are_reported() {
        let bus = Mock::default();
        assert!(Crucial.show(&bus, &[0x39, 0x3a], &[], true).is_err());
        assert!(bus.writes.borrow().is_empty());
        let bus = Mock {
            mismatch: true,
            ..Default::default()
        };
        assert!(
            Crucial
                .show(&bus, &[0x39, 0x3a], &[Color([1, 2, 3]); 8], true)
                .unwrap_err()
                .to_string()
                .contains("回读不匹配")
        );
    }
}
