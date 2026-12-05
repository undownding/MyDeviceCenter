//! ENE address discovery and register protocol. No SPD, remapping or persistent writes.
use super::{Color, MemoryInfo, Protocol, smbus::Smbus};
use std::io;
const ADDRESSES: std::ops::RangeInclusive<u8> = 0x70..=0x76;

trait EneRead {
    fn signature(&self, addr: u8, index: u8) -> io::Result<u8>;
    fn read(&self, addr: u8, reg: u16) -> io::Result<u8>;
}
trait Ene: EneRead {
    fn write(&self, addr: u8, reg: u16, value: u8) -> io::Result<()>;
}
struct Registers<'a>(&'a dyn Smbus);
impl EneRead for Registers<'_> {
    fn signature(&self, a: u8, i: u8) -> io::Result<u8> {
        self.0.read_byte(a, 0xa0 + i)
    }
    fn read(&self, a: u8, reg: u16) -> io::Result<u8> {
        self.0
            .write_word(a, 0, reg.swap_bytes())
            .map_err(|e| io::Error::other(format!("选择寄存器 0x{reg:04X} 失败。{e}")))?;
        self.0
            .read_byte(a, 0x81)
            .map_err(|e| io::Error::other(format!("读取寄存器 0x{reg:04X} 失败。{e}")))
    }
}
impl Ene for Registers<'_> {
    fn write(&self, a: u8, reg: u16, value: u8) -> io::Result<()> {
        self.0
            .write_word(a, 0, reg.swap_bytes())
            .and_then(|_| self.0.write_byte(a, 1, value))
            .map_err(|e| io::Error::other(format!("内存 0x{a:02X} 写入 0x{reg:04X} 失败。{e}")))?;
        Ok(())
    }
}

enum Identity {
    Mismatch { index: u8, actual: u8 },
    Firmware([u8; 15]),
}

fn identity(bus: &impl EneRead, addr: u8) -> io::Result<Identity> {
    for i in 0..16 {
        let actual = bus
            .signature(addr, i)
            .map_err(|e| io::Error::other(format!("读取签名 0x{:02X} 失败。{e}", 0xa0 + i)))?;
        if actual != i {
            return Ok(Identity::Mismatch { index: i, actual });
        }
    }
    let mut id = [0; 15];
    for (i, v) in id.iter_mut().enumerate() {
        *v = bus.read(addr, 0x1000 + i as u16)?
    }
    Ok(Identity::Firmware(id))
}

// V1 channel metadata with V2 direct color registers.
pub(super) struct EneV1V2 {
    pub firmware: &'static [u8; 15],
    pub zone: u8,
}

impl Protocol for EneV1V2 {
    fn discover(
        &self,
        bus: &dyn Smbus,
        info: MemoryInfo,
        log: &mut dyn io::Write,
    ) -> io::Result<Vec<u8>> {
        self.scan(&Registers(bus), info, log)
    }
    fn show(
        &self,
        bus: &dyn Smbus,
        devices: &[u8],
        colors: &[Color],
        initialize: bool,
    ) -> io::Result<()> {
        show(&Registers(bus), devices, colors, initialize)
    }
}

impl EneV1V2 {
    fn inspect(&self, bus: &impl EneRead, addr: u8, leds: u8) -> io::Result<(bool, String)> {
        let id = match identity(bus, addr)? {
            Identity::Mismatch { index, actual } => {
                return Ok((
                    false,
                    format!(
                        "签名 0x{:02X} 不匹配，预期 0x{index:02X}，收到 0x{actual:02X}",
                        0xa0 + index
                    ),
                ));
            }
            Identity::Firmware(id) => id,
        };
        let name = String::from_utf8_lossy(&id);
        if &id != self.firmware {
            return Ok((false, format!("固件 {name:?} 不匹配，跳过配置表")));
        }
        let n = bus.read(addr, 0x1c02)?;
        let zone = bus.read(addr, 0x1c13)?;
        let valid = n == leds && zone == self.zone;
        Ok((
            valid,
            format!("固件 {name:?} 灯珠[0x1C02]={n} 分区[0x1C13]=0x{zone:02X} 匹配={valid}"),
        ))
    }

    fn scan(
        &self,
        bus: &impl EneRead,
        info: MemoryInfo,
        log: &mut dyn io::Write,
    ) -> io::Result<Vec<u8>> {
        // Only assigned ENE RAM addresses. Never touch shared 0x77 or SPD 0x50..57.
        let mut dimms = Vec::new();
        let mut failed = 0;
        let mut first_error = None;
        for addr in ADDRESSES {
            write!(log, "0x{addr:02X} ")?;
            log.flush()?;
            match self.inspect(bus, addr, info.leds) {
                Ok((valid, details)) => {
                    writeln!(log, "{details}")?;
                    if valid {
                        dimms.push(addr);
                    }
                }
                Err(e) => {
                    writeln!(log, "{e}")?;
                    failed += 1;
                    first_error.get_or_insert_with(|| format!("0x{addr:02X} {e}"));
                }
            }
        }
        if failed == ADDRESSES.len() {
            return Err(io::Error::other(format!(
                "ENE 地址检查均失败，未写入。首个错误为 {}",
                first_error.unwrap_or_default()
            )));
        }
        writeln!(log, "匹配的 {} 内存数量为 {}", info.name, dimms.len())?;
        if dimms.len() != info.count {
            return Err(io::Error::other(format!(
                "识别到 {} 条匹配的内存，预期 {} 条，未写入",
                dimms.len(),
                info.count
            )));
        }
        Ok(dimms)
    }
}

fn show(bus: &impl Ene, devices: &[u8], colors: &[Color], initialize: bool) -> io::Result<()> {
    let bytes = colors
        .iter()
        .copied()
        .flat_map(|Color([r, g, b])| [r, b, g]);
    for &addr in devices {
        for (i, byte) in bytes.clone().enumerate() {
            bus.write(addr, 0x8100 + i as u16, byte)?;
        }
        // Once direct mode is verified, the live color registers suffice.
        if !initialize {
            continue;
        }
        bus.write(addr, 0x8020, 1)?;
        bus.write(addr, 0x80a0, 1)?;
        if bus.read(addr, 0x8020)? != 1 {
            return Err(io::Error::other(format!(
                "内存 0x{addr:02X} 灯效模式回读不匹配"
            )));
        }
        for (i, byte) in bytes.clone().enumerate() {
            let reg = 0x8100 + i as u16;
            let actual = bus.read(addr, reg)?;
            if actual != byte {
                return Err(io::Error::other(format!(
                    "内存 0x{addr:02X} 颜色 0x{reg:04X} 回读不匹配，预期 {byte:02X}，收到 {actual:02X}"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    const CONFIG: EneV1V2 = EneV1V2 {
        firmware: b"AUDA0-E6K5-0101",
        zone: 5,
    };
    const INFO: MemoryInfo = MemoryInfo {
        name: "XPG",
        count: 2,
        leds: 8,
    };
    fn find_pair(bus: &impl EneRead, log: &mut impl io::Write) -> io::Result<Vec<u8>> {
        CONFIG.scan(bus, INFO, log)
    }
    fn set_pair(bus: &impl Ene, colors: [Color; 8]) -> io::Result<()> {
        let devices = find_pair(bus, &mut io::sink())?;
        show(bus, &devices, &colors, true)
    }

    #[derive(Default)]
    struct Mock {
        devices: Vec<u8>,
        writes: RefCell<BTreeMap<(u8, u16), u8>>,
        mismatch: bool,
    }
    impl EneRead for Mock {
        fn signature(&self, a: u8, i: u8) -> io::Result<u8> {
            assert!((0x70..=0x76).contains(&a));
            Ok(if self.devices.contains(&a) { i } else { 255 })
        }
        fn read(&self, a: u8, reg: u16) -> io::Result<u8> {
            assert!(self.devices.contains(&a));
            Ok(match reg {
                0x1000..=0x100e => b"AUDA0-E6K5-0101"[(reg - 0x1000) as usize],
                0x1c02 => 8,
                0x1c13 => 0x05,
                0x8100 if self.mismatch => 0,
                _ => self.writes.borrow()[&(a, reg)],
            })
        }
    }
    impl Ene for Mock {
        fn write(&self, a: u8, reg: u16, v: u8) -> io::Result<()> {
            assert!(self.devices.contains(&a));
            assert!(matches!(reg, 0x8100..=0x8117 | 0x8020 | 0x80a0));
            self.writes.borrow_mut().insert((a, reg), v);
            Ok(())
        }
    }
    // No Ene::write implementation: diagnostics can only select/read registers.
    struct ProbeMock {
        id: [u8; 15],
        count: u8,
        zone: u8,
    }
    impl EneRead for ProbeMock {
        fn signature(&self, a: u8, i: u8) -> io::Result<u8> {
            match a {
                0x70 if i == 4 => Err(io::Error::other("test transfer error")),
                0x70..=0x72 => Ok(i),
                0x73..=0x76 if i == 0 => Ok(0xff),
                _ => panic!("unexpected signature read {a:x}/{i}"),
            }
        }
        fn read(&self, a: u8, reg: u16) -> io::Result<u8> {
            assert!(matches!(a, 0x71 | 0x72));
            Ok(match reg {
                0x1000..=0x100e => self.id[(reg - 0x1000) as usize],
                0x1c02 if &self.id == b"AUDA0-E6K5-0101" => self.count,
                0x1c13 if &self.id == b"AUDA0-E6K5-0101" => self.zone,
                _ => panic!("unexpected register {reg:x}"),
            })
        }
    }
    #[test]
    fn probe_reports_v1_and_continues_after_a_failed_signature() {
        let bus = ProbeMock {
            id: *b"AUDA0-E6K5-0101",
            count: 8,
            zone: 0x05,
        };
        let mut log = Vec::new();
        find_pair(&bus, &mut log).unwrap();
        let report = String::from_utf8(log).unwrap();
        assert!(report.contains("0x70 读取签名 0xA4 失败。test transfer error"));
        assert!(report.contains("0x76 签名 0xA0 不匹配"));
        assert_eq!(report.matches("0x1C13]=0x05").count(), 2);
        assert_eq!(report.matches("匹配=true").count(), 2);
    }
    #[test]
    fn discovery_uses_the_configured_led_count_and_zone() {
        let bus = ProbeMock {
            id: *b"AUDA0-E6K5-0101",
            count: 12,
            zone: 0x09,
        };
        let config = EneV1V2 {
            zone: 0x09,
            ..CONFIG
        };
        let info = MemoryInfo { leds: 12, ..INFO };
        assert_eq!(
            config.scan(&bus, info, &mut io::sink()).unwrap(),
            [0x71, 0x72]
        );
        assert!(config.scan(&bus, INFO, &mut io::sink()).is_err());
        assert!(CONFIG.scan(&bus, info, &mut io::sink()).is_err());
    }

    #[test]
    fn probe_rejects_unknown_firmware_and_invalid_configs() {
        for (id, count, zone) in [
            (*b"UNKNOWN-CHIP-01", 8, 0x05),
            (*b"AUMA0-E6K5-1114", 8, 0x05),
            (*b"AUDA0-E6K5-0101", 10, 0x05),
            (*b"AUDA0-E6K5-0101", 8, 0x0e),
            (*b"AUDA0-E6K5-0101", 11, 0x05),
            (*b"AUDA0-E6K5-0101", 8, 0x84),
        ] {
            let mut log = Vec::new();
            assert!(find_pair(&ProbeMock { id, count, zone }, &mut log).is_err());
            assert!(String::from_utf8(log).unwrap().contains("数量为 0"));
        }
    }
    #[test]
    fn probe_does_not_apply_to_supported_devices() {
        let bus = Mock {
            devices: vec![0x71, 0x73],
            ..Default::default()
        };
        let mut log = Vec::new();
        find_pair(&bus, &mut log).unwrap();
        assert_eq!(
            String::from_utf8(log)
                .unwrap()
                .matches("0x1C13]=0x05")
                .count(),
            2
        );
        assert!(bus.writes.borrow().is_empty());
    }
    #[test]
    fn only_a_matched_pair_can_receive_a_color() {
        for devices in [vec![], vec![0x70], vec![0x70, 0x71, 0x72]] {
            let bus = Mock {
                devices,
                ..Default::default()
            };
            assert!(set_pair(&bus, [Color([255, 68, 0]); 8]).is_err());
            assert!(bus.writes.borrow().is_empty());
        }
    }
    #[test]
    fn subsequent_frames_only_write_live_colors_for_the_verified_pair() {
        let bus = Mock {
            devices: vec![0x71, 0x73],
            ..Default::default()
        };
        let pair = find_pair(&bus, &mut io::sink()).unwrap();
        show(&bus, &pair, &[Color([1, 2, 3]); 8], true).unwrap();
        for color in [Color([0, 0, 0]), Color([10, 20, 30])] {
            bus.writes.borrow_mut().clear();
            show(&bus, &pair, &[color; 8], false).unwrap();
            let writes = bus.writes.borrow();
            assert_eq!(writes.len(), 48);
            let [r, g, b] = color.0;
            for &addr in &pair {
                for i in 0..24 {
                    assert_eq!(writes[&(addr, 0x8100 + i)], [r, b, g][i as usize % 3]);
                }
            }
        }
    }

    #[test]
    fn both_dimms_receive_rbg_and_require_matching_readback() {
        let mut bus = Mock {
            devices: vec![0x71, 0x73],
            ..Default::default()
        };
        let color = Color::parse("FF4400").unwrap();
        assert_eq!(color.hex(), "FF4400");
        assert!(Color::parse("FF4400FF").is_none());
        set_pair(&bus, [color; 8]).unwrap();
        for a in [0x71, 0x73] {
            let writes = bus.writes.borrow();
            assert_eq!(writes[&(a, 0x8100)], 255);
            assert_eq!(writes[&(a, 0x8101)], 0);
            assert_eq!(writes[&(a, 0x8102)], 68);
            assert_eq!(writes[&(a, 0x8117)], 68);
            assert_eq!(writes[&(a, 0x80a0)], 1);
            assert_eq!(writes.len(), 2 * (8 * 3 + 2));
        }
        bus.mismatch = true;
        assert!(set_pair(&bus, [color; 8]).is_err());
    }

    #[test]
    fn both_dimms_receive_each_gradient_pixel_in_rbg_order() {
        let bus = Mock {
            devices: vec![0x71, 0x73],
            ..Default::default()
        };
        let colors = std::array::from_fn(|i| Color([i as u8, 99, 200 - i as u8]));
        set_pair(&bus, colors).unwrap();
        let writes = bus.writes.borrow();
        for addr in [0x71, 0x73] {
            for (i, Color([r, g, b])) in colors.into_iter().enumerate() {
                let reg = 0x8100 + 3 * i as u16;
                assert_eq!(
                    [
                        writes[&(addr, reg)],
                        writes[&(addr, reg + 1)],
                        writes[&(addr, reg + 2)]
                    ],
                    [r, b, g]
                );
            }
        }
    }
}
