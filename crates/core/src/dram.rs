//! Narrow ENE DDR5 lighting path for the two XPG DIMMs on the target board.
//! No SPD access, address remapping, EEPROM save or arbitrary user-provided bus commands.
use crate::rgb::{self, Lease};
use libloading::Library;
use sha2::{Digest, Sha256};
use std::{ffi::c_void, io, path::Path};

const MODULE_SHA: &str = "76b082a144027244fe7bbf3ca0e987e7dfa279aa87e0ccc2a6a918e10e2038e1";
const DLL_SHA: &str = "d71f62627d66983bb9f5b1c269f27bcd8c1b8a46e794377a6330f84c198f4443";
const DLL: &str = r"C:\Program Files\PawnIO\PawnIOLib.dll";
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
        let blob = checked(module, MODULE_SHA)?;
        checked(Path::new(DLL), DLL_SHA)?;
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
            status(open(&mut handle))?;
            let bus = Self {
                handle,
                execute,
                close,
                _library: library,
            };
            status(load(handle, blob.as_ptr(), blob.len()))?;
            Ok(bus)
        }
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

trait Ene {
    fn signature(&self, addr: u8, index: u8) -> io::Result<u8>;
    fn read(&self, addr: u8, reg: u16) -> io::Result<u8>;
    fn write(&self, addr: u8, reg: u16, value: u8) -> io::Result<()>;
}
impl Ene for Bus {
    fn signature(&self, a: u8, i: u8) -> io::Result<u8> {
        self.transfer(a, true, 0xa0 + i, 2, 0)
    }
    fn read(&self, a: u8, reg: u16) -> io::Result<u8> {
        self.transfer(a, false, 0, 3, reg.swap_bytes())?;
        self.transfer(a, true, 0x81, 2, 0)
    }
    fn write(&self, a: u8, reg: u16, value: u8) -> io::Result<()> {
        self.transfer(a, false, 0, 3, reg.swap_bytes())?;
        self.transfer(a, false, 1, 2, value as u16)?;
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

fn identify(bus: &impl Ene, addr: u8) -> io::Result<Option<u8>> {
    if bus.signature(addr, 0)? != 0 {
        return Ok(None);
    }
    for i in 1..16 {
        if bus.signature(addr, i)? != i {
            return Ok(None);
        }
    }
    let mut id = [0; 15];
    for (i, v) in id.iter_mut().enumerate() {
        *v = bus.read(addr, 0x1000 + i as u16)?
    }
    let count_offset = match &id {
        b"AUMA0-E6K5-0104" | b"AUMA0-E6K5-0105" | b"AUMA0-E6K5-0106" => 2,
        b"AUMA0-E6K5-0107" | b"AUMA0-E6K5-1107" | b"AUMA0-E6K5-1110" | b"AUMA0-E6K5-1111"
        | b"AUMA0-E6K5-1113" | b"AUMA0-E6K5-1114" => 3,
        _ => return Ok(None),
    };
    let count = bus.read(addr, 0x1c00 + count_offset)?;
    if !(1..=10).contains(&count) || !matches!(bus.read(addr, 0x1c1b)?, 0x05 | 0x0e | 0x8a) {
        return Ok(None);
    }
    Ok(Some(count))
}

fn set_pair(bus: &impl Ene, Color([r, g, b]): Color) -> io::Result<()> {
    // Only assigned ENE RAM addresses. Never touch shared 0x77 or SPD 0x50..57.
    let mut dimms = Vec::new();
    let mut failed = Vec::new();
    for addr in 0x70..=0x76 {
        match identify(bus, addr) {
            Ok(Some(n)) => dimms.push((addr, n)),
            Ok(None) => {}
            Err(e) => failed.push(format!("0x{addr:02X} {e}")),
        }
    }
    if failed.len() == 7 {
        return Err(io::Error::other(format!(
            "ENE 灯控地址均未响应，未写入。首个错误为 {}",
            failed[0]
        )));
    }
    if dimms.len() != 2 {
        return Err(io::Error::other(format!(
            "识别到 {} 条匹配的 ENE 内存，未写入",
            dimms.len()
        )));
    }
    for &(addr, n) in &dimms {
        for i in 0..u16::from(n) * 3 {
            bus.write(addr, 0x8100 + i, [r, b, g][i as usize % 3])?;
        }
        bus.write(addr, 0x8020, 1)?;
        bus.write(addr, 0x80a0, 1)?;
        if bus.read(addr, 0x8020)? != 1 {
            return Err(io::Error::other("内存灯效模式回读不匹配"));
        }
        for i in 0..u16::from(n) * 3 {
            if bus.read(addr, 0x8100 + i)? != [r, b, g][i as usize % 3] {
                return Err(io::Error::other("内存颜色回读不匹配"));
            }
        }
    }
    Ok(())
}

/// One solid color for the matched pair. No long-running SMBus animation loop.
pub fn apply(module: &Path, color: Color) -> io::Result<()> {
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
    let _lease = Lease::smbus()?;
    let bus =
        Bus::open(module).map_err(|e| io::Error::other(format!("无法载入 I801 模块。{e}")))?;
    rgb::available()?;
    set_pair(&bus, color)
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
    impl Ene for Mock {
        fn signature(&self, a: u8, i: u8) -> io::Result<u8> {
            assert!((0x70..=0x76).contains(&a));
            Ok(if self.devices.contains(&a) { i } else { 255 })
        }
        fn read(&self, a: u8, reg: u16) -> io::Result<u8> {
            assert!(self.devices.contains(&a));
            Ok(match reg {
                0x1000..=0x100e => b"AUMA0-E6K5-1114"[(reg - 0x1000) as usize],
                0x1c03 => 10,
                0x1c1b => 0x8a,
                0x8100 if self.mismatch => 0,
                _ => self.writes.borrow()[&(a, reg)],
            })
        }
        fn write(&self, a: u8, reg: u16, v: u8) -> io::Result<()> {
            assert!(self.devices.contains(&a));
            assert!(matches!(reg, 0x8100..=0x811d | 0x8020 | 0x80a0));
            self.writes.borrow_mut().insert((a, reg), v);
            Ok(())
        }
    }
    #[test]
    fn only_a_matched_pair_can_receive_a_color() {
        for devices in [vec![], vec![0x70], vec![0x70, 0x71, 0x72]] {
            let bus = Mock {
                devices,
                ..Default::default()
            };
            assert!(set_pair(&bus, Color([255, 68, 0])).is_err());
            assert!(bus.writes.borrow().is_empty());
        }
    }
    #[test]
    fn both_dimms_receive_rbg_and_require_matching_readback() {
        let mut bus = Mock {
            devices: vec![0x70, 0x71],
            ..Default::default()
        };
        let color = Color::parse("FF4400").unwrap();
        assert_eq!(color.hex(), "FF4400");
        assert!(Color::parse("FF4400FF").is_none());
        set_pair(&bus, color).unwrap();
        for a in [0x70, 0x71] {
            let writes = bus.writes.borrow();
            assert_eq!(writes[&(a, 0x8100)], 255);
            assert_eq!(writes[&(a, 0x8101)], 0);
            assert_eq!(writes[&(a, 0x8102)], 68);
            assert_eq!(writes[&(a, 0x80a0)], 1);
        }
        bus.mismatch = true;
        assert!(set_pair(&bus, color).is_err());
    }
}
