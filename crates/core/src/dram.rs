//! Narrow ENE DDR5 lighting path for the two XPG DIMMs on the target board.
//! No SPD access, address remapping, EEPROM save or arbitrary user-provided bus commands.
use crate::rgb::{self, Lease};
use libloading::Library;
use sha2::{Digest, Sha256};
use std::{ffi::c_void, io, path::Path};

const MODULE_SHA: &str = "76b082a144027244fe7bbf3ca0e987e7dfa279aa87e0ccc2a6a918e10e2038e1";
const DLL_SHA: &str = "d71f62627d66983bb9f5b1c269f27bcd8c1b8a46e794377a6330f84c198f4443";
const DLL: &str = r"C:\Program Files\PawnIO\PawnIOLib.dll";
const ADDRESSES: std::ops::RangeInclusive<u8> = 0x70..=0x76;
type Handle = *mut c_void;
type Open = unsafe extern "system" fn(*mut Handle) -> i32;
type Load = unsafe extern "system" fn(Handle, *const u8, usize) -> i32;
type Execute = unsafe extern "system" fn(
    Handle,
    *const i8,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> i32;
type Close = unsafe extern "system" fn(Handle) -> i32;

struct Bus {
    handle: Handle,
    execute: Execute,
    close: Close,
    _library: Library,
}

fn checked(path: &Path, expected: &str) -> io::Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(io::Error::other("PawnIO 组件版本或校验值不匹配"));
    }
    Ok(bytes)
}

fn status(hr: i32) -> io::Result<()> {
    if hr < 0 {
        Err(io::Error::other(format!("PawnIO 0x{hr:08X}")))
    } else {
        Ok(())
    }
}

impl Bus {
    fn open(module: &Path) -> io::Result<Self> {
        let blob = checked(module, MODULE_SHA)
            .map_err(|e| io::Error::other(format!("SmbusI801.bin: {e}")))?;
        checked(Path::new(DLL), DLL_SHA)
            .map_err(|e| io::Error::other(format!("PawnIOLib.dll: {e}")))?;
        // SAFETY: pinned x64 PawnIOLib 2.2.0, signatures from PawnIOLib.h.
        // Keep the DLL alive until the executor handle is closed.
        unsafe {
            let library = Library::new(DLL).map_err(io::Error::other)?;
            let open = *library
                .get::<Open>(b"pawnio_open")
                .map_err(io::Error::other)?;
            let load = *library
                .get::<Load>(b"pawnio_load")
                .map_err(io::Error::other)?;
            let close = *library
                .get::<Close>(b"pawnio_close")
                .map_err(io::Error::other)?;
            let execute = *library
                .get::<Execute>(b"pawnio_execute")
                .map_err(io::Error::other)?;
            let mut handle = std::ptr::null_mut();
            status(open(&mut handle)).map_err(|e| io::Error::other(format!("pawnio_open: {e}")))?;
            let bus = Self {
                handle,
                execute,
                close,
                _library: library,
            };
            status(load(handle, blob.as_ptr(), blob.len()))
                .map_err(|e| io::Error::other(format!("pawnio_load: {e}")))?;
            Ok(bus)
        }
    }

    fn pci_id(&self) -> io::Result<u32> {
        let mut out = [0u64; 3];
        let mut count = 0;
        // SAFETY: ioctl_identity takes no input and returns three 64-bit cells.
        let hr = unsafe {
            (self.execute)(
                self.handle,
                c"ioctl_identity".as_ptr(),
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len(),
                &mut count,
            )
        };
        status(hr).map_err(|e| io::Error::other(format!("ioctl_identity: {e}")))?;
        if count != out.len() {
            return Err(io::Error::other(format!(
                "ioctl_identity 返回 {count} 项，预期 3 项"
            )));
        }
        Ok(out[2] as u32)
    }

    fn transfer(&self, addr: u8, read: bool, cmd: u8, protocol: u8, value: u16) -> io::Result<u8> {
        let input = [
            addr as u64,
            read as u64,
            cmd as u64,
            protocol as u64,
            value as u64,
        ];
        let mut out = 0;
        let mut count = 0;
        // SAFETY: byte reads return one cell. Word and byte writes have no output.
        let hr = unsafe {
            (self.execute)(
                self.handle,
                c"ioctl_smbus_xfer".as_ptr(),
                input.as_ptr(),
                if read { 4 } else { 5 },
                &mut out,
                usize::from(read),
                &mut count,
            )
        };
        status(hr)?;
        if read && (count != 1 || out > 255) {
            return Err(io::Error::other("SMBus 返回数据不完整"));
        }
        Ok(out as u8)
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner of a successfully opened executor.
        unsafe {
            (self.close)(self.handle);
        }
    }
}

trait EneRead {
    fn signature(&self, addr: u8, index: u8) -> io::Result<u8>;
    fn read(&self, addr: u8, reg: u16) -> io::Result<u8>;
}
trait Ene: EneRead {
    fn write(&self, addr: u8, reg: u16, value: u8) -> io::Result<()>;
}
impl EneRead for Bus {
    fn signature(&self, a: u8, i: u8) -> io::Result<u8> {
        self.transfer(a, true, 0xa0 + i, 2, 0)
    }
    fn read(&self, a: u8, reg: u16) -> io::Result<u8> {
        self.transfer(a, false, 0, 3, reg.swap_bytes())
            .map_err(|e| io::Error::other(format!("选择寄存器 0x{reg:04X} 失败。{e}")))?;
        self.transfer(a, true, 0x81, 2, 0)
            .map_err(|e| io::Error::other(format!("读取寄存器 0x{reg:04X} 失败。{e}")))
    }
}
impl Ene for Bus {
    fn write(&self, a: u8, reg: u16, value: u8) -> io::Result<()> {
        self.transfer(a, false, 0, 3, reg.swap_bytes())
            .and_then(|_| self.transfer(a, false, 1, 2, value as u16))
            .map_err(|e| io::Error::other(format!("内存 0x{a:02X} 写入 0x{reg:04X} 失败。{e}")))?;
        Ok(())
    }
}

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

// The two XPG modules use V1 channel metadata but V2 direct colors.
const FIRMWARE: &[u8; 15] = b"AUDA0-E6K5-0101";
pub const LEDS: u8 = 8;
pub type Frame = [Color; LEDS as usize];
const ZONE: u8 = 0x05;

fn inspect(bus: &impl EneRead, addr: u8) -> io::Result<(bool, String)> {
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
    if &id != FIRMWARE {
        return Ok((false, format!("固件 {name:?} 不匹配，跳过配置表")));
    }
    let n = bus.read(addr, 0x1c02)?;
    let zone = bus.read(addr, 0x1c13)?;
    let valid = n == LEDS && zone == ZONE;
    Ok((
        valid,
        format!("固件 {name:?} 灯珠[0x1C02]={n} 分区[0x1C13]=0x{zone:02X} 匹配={valid}"),
    ))
}

fn find_pair(bus: &impl EneRead, log: &mut impl io::Write) -> io::Result<[u8; 2]> {
    // Only assigned ENE RAM addresses. Never touch shared 0x77 or SPD 0x50..57.
    let mut dimms = Vec::new();
    let mut failed = 0;
    let mut first_error = None;
    for addr in ADDRESSES {
        write!(log, "0x{addr:02X} ")?;
        log.flush()?;
        match inspect(bus, addr) {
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
    writeln!(log, "匹配的 XPG 内存数量为 {}", dimms.len())?;
    dimms.try_into().map_err(|v: Vec<u8>| {
        io::Error::other(format!("识别到 {} 条匹配的 XPG 内存，未写入", v.len()))
    })
}

fn show_pair(bus: &impl Ene, pair: [u8; 2], colors: Frame, initialize: bool) -> io::Result<()> {
    let bytes = colors.into_iter().flat_map(|Color([r, g, b])| [r, b, g]);
    for addr in pair {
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

fn open_bus(module: &Path) -> io::Result<(Bus, Lease)> {
    #[derive(serde::Deserialize)]
    struct Dimm {
        #[serde(rename = "PartNumber")]
        part: String,
    }
    let wmi = wmi::WMIConnection::new().map_err(io::Error::other)?;
    let dimms: Vec<Dimm> = wmi
        .raw_query("SELECT PartNumber FROM Win32_PhysicalMemory")
        .map_err(io::Error::other)?;
    if dimms.len() != 2
        || !dimms
            .iter()
            .all(|d| d.part.trim() == "AX5U6400C3232G-DBROG")
    {
        return Err(io::Error::other("内存型号与目标配置不匹配"));
    }
    rgb::available()?;
    let lease = Lease::smbus().map_err(|e| io::Error::other(format!("SMBus 互斥锁。{e}")))?;
    let bus =
        Bus::open(module).map_err(|e| io::Error::other(format!("无法载入 I801 模块。{e}")))?;
    rgb::available()?;
    let pci = bus.pci_id()?;
    if pci != 0x7f23_8086 {
        return Err(io::Error::other(format!(
            "SMBus 控制器 {:04X}:{:04X} 与目标主板不匹配",
            pci as u16,
            pci >> 16
        )));
    }
    Ok((bus, lease))
}

/// Retain the validated controller and pair, but yield the shared SMBus between frames.
pub struct Memory {
    bus: Bus,
    pair: [u8; 2],
    initialized: bool,
}

impl Memory {
    pub fn open(module: &Path) -> io::Result<Self> {
        let (bus, _lease) = open_bus(module)?;
        let pair = find_pair(&bus, &mut io::sink())?;
        Ok(Self {
            bus,
            pair,
            initialized: false,
        })
    }

    pub fn show(&mut self, color: Color) -> io::Result<()> {
        let _lease = Lease::smbus()?;
        rgb::available()?;
        show_pair(
            &self.bus,
            self.pair,
            [color; LEDS as usize],
            !self.initialized,
        )?;
        self.initialized = true;
        Ok(())
    }
}

pub fn apply(module: &Path, color: Color) -> io::Result<()> {
    apply_frame(module, [color; LEDS as usize])
}

pub fn apply_frame(module: &Path, colors: Frame) -> io::Result<()> {
    let (bus, _lease) = open_bus(module)?;
    set_pair(&bus, colors)
}

fn set_pair(bus: &impl Ene, colors: Frame) -> io::Result<()> {
    let pair = find_pair(bus, &mut io::sink())?;
    show_pair(bus, pair, colors, true)
}

/// Diagnose the target B860M without changing RGB settings. ENE register reads
/// still require a bus write to select the register after signature validation.
pub fn probe(module: &Path, log: &mut impl io::Write) -> io::Result<()> {
    let (bus, _lease) = open_bus(module)?;
    writeln!(log, "I801 PCI 8086:7F23")?;
    find_pair(&bus, log).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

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
        show_pair(&bus, pair, [Color([1, 2, 3]); 8], true).unwrap();
        for color in [Color([0, 0, 0]), Color([10, 20, 30])] {
            bus.writes.borrow_mut().clear();
            show_pair(&bus, pair, [color; 8], false).unwrap();
            let writes = bus.writes.borrow();
            assert_eq!(writes.len(), 48);
            let [r, g, b] = color.0;
            for addr in pair {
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
