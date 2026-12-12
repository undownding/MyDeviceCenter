//! One-shot STM32 keyboard updates. Pair in application mode first, then
//! require the ROM bootloader on the same physical port. No generic DFU writes.
mod catalog;
mod protocol;
mod usb;

pub use catalog::models;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};
pub use usb::keyboard_connected;

const BASE: u32 = 0x0800_0000;
const PAGE: usize = 2048;
const RESERVE: usize = 8192;
const MAX: usize = 256 * 1024;
const ROM: (u16, u16) = (0x0483, 0xdf11);

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Chip {
    STM32F072,
    STM32F303,
    STM32L432,
}
impl Chip {
    fn max_flash(self) -> usize {
        match self {
            Self::STM32F072 => 128 * 1024,
            Self::STM32F303 | Self::STM32L432 => MAX,
        }
    }
    fn ram_end(self) -> u32 {
        match self {
            Self::STM32F072 => 0x2000_4000,
            Self::STM32F303 => 0x2000_c000,
            Self::STM32L432 => 0x2001_0000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Model {
    pub name: &'static str,
    pub vid: u16,
    pub pid: u16,
    pub chip: Chip,
    /// Shared GMMK IDs additionally require bcdDevice 0001 and an exact
    /// layout string on *both* the runtime device and the firmware.
    product: Option<&'static str>,
}

impl Model {
    fn ids(self) -> (u16, u16) {
        (self.vid, self.pid)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Image {
    model: Model,
    size: usize,
    sha256: String,
    #[serde(skip)]
    bytes: Vec<u8>,
}

fn device_descriptor(d: &[u8]) -> bool {
    d[..2] == [18, 1]
        && matches!(d[3], 1 | 2)
        && matches!(&d[4..7], [0, 0, 0] | [0xef, 2, 1])
        && matches!(d[7], 8 | 16 | 32 | 64)
        && d[14] != 0
        && d[15] != 0
        && d[17] == 1
}

fn ids(d: &[u8]) -> (u16, u16) {
    (
        u16::from_le_bytes([d[8], d[9]]),
        u16::from_le_bytes([d[10], d[11]]),
    )
}

fn usb_string(bytes: &[u8], name: &str) -> bool {
    let mut data = vec![0, 3];
    data.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    data[0] = data.len() as u8;
    bytes.windows(data.len()).any(|b| b == data)
}

impl Image {
    pub fn load(path: &Path) -> io::Result<Self> {
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("bin"))
        {
            return Err(invalid("请选择键盘主控的 .bin 固件"));
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("请选择普通固件文件"));
        }
        let mut bytes = Vec::new();
        file.take(MAX as u64 + 1).read_to_end(&mut bytes)?;
        Self::parse(bytes)
    }

    fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        let size = bytes.len();
        if !(8192..=MAX).contains(&size) || !size.is_multiple_of(4) {
            return Err(invalid("键盘固件长度异常，请选择完整的 STM32 QMK 应用固件"));
        }
        let mut descriptors = bytes.windows(18).filter(|d| device_descriptor(d));
        let d = descriptors
            .next()
            .ok_or_else(|| invalid("未发现 QMK USB 设备描述符"))?;
        if descriptors.next().is_some() {
            return Err(invalid("固件存在多个 USB 设备描述符，无法确定型号"));
        }
        let ids = ids(d);
        let mut candidates = models().filter(|m| {
            m.ids() == ids
                && m.product
                    .is_none_or(|s| d[12..14] == [1, 0] && usb_string(&bytes, s))
        });
        let model = candidates.next().ok_or_else(|| {
            io::Error::other(format!(
                "未适配此固件的型号、版本或布局（{:04X}:{:04X}）",
                ids.0, ids.1
            ))
        })?;
        if candidates.next().is_some() {
            return Err(invalid("无法唯一确认键盘布局"));
        }
        let sp = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        let reset = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if size > model.chip.max_flash() - RESERVE
            || sp <= 0x2000_0000
            || sp > model.chip.ram_end()
            || !sp.is_multiple_of(4)
            || reset & 1 == 0
            || !(BASE + 64..BASE + size as u32).contains(&(reset & !1))
        {
            return Err(invalid("固件大小、初始栈或复位入口不符合该型号"));
        }
        Ok(Self {
            model,
            size,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            bytes,
        })
    }
    pub fn model(&self) -> Model {
        self.model
    }
    pub fn size(&self) -> usize {
        self.size
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

#[derive(Clone)]
pub struct Binding {
    model: Model,
    port: String,
    size: usize,
    digest: String,
}

impl Binding {
    pub fn pair(image: &Image) -> io::Result<Self> {
        let port = usb::keyboard_port(image.model)?;
        Ok(Self {
            model: image.model,
            port,
            size: image.size,
            digest: image.sha256.clone(),
        })
    }
    pub fn model(&self) -> Model {
        self.model
    }
    pub fn port(&self) -> &str {
        &self.port
    }
}

pub struct Bootloader {
    binding: Binding,
    path: String,
    file: File,
    memory: protocol::Memory,
}

impl Bootloader {
    pub fn detect(binding: Binding) -> io::Result<Self> {
        let path = usb::rom_path(&binding)?;
        let file = usb::open(&path)?;
        let memory = usb::Device::new(&file)?.inspect()?;
        memory.check(binding.model.chip, binding.size)?;
        Ok(Self {
            binding,
            path,
            file,
            memory,
        })
    }

    pub fn model(&self) -> Model {
        self.binding.model
    }
    pub fn capacity(&self) -> usize {
        self.memory.flash
    }

    pub fn transfer(self, image: Image, progress: impl FnMut(usize)) -> io::Result<()> {
        if self.binding.model != image.model
            || self.binding.digest != image.sha256
            || usb::rom_path(&self.binding)? != self.path
        {
            return Err(invalid("键盘或 USB 端口已变化，未写入"));
        }
        // Reuse the original open file. A replacement enumerating at the
        // same port cannot silently substitute a fresh handle.
        let mut device = usb::Device::new(&self.file)?;
        if device.inspect()? != self.memory {
            return Err(invalid("引导程序信息已变化，未写入"));
        }
        protocol::flash(&mut device, &self.memory, &image, progress)
    }
}

#[cfg(test)]
mod tests;
