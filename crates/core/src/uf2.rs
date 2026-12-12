//! Offline validation for a narrow subset of UF2 keyboard application images.
//! A family ID cannot identify a keyboard PCB, its revision, or a split half.
//! https://github.com/microsoft/uf2
mod drive;
pub use drive::Bootloader;

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

const BLOCK: usize = 512;
const PAYLOAD: usize = 256;
const MAX_FILE: usize = 4 * 1024 * 1024;
const RP2040: u32 = 0xe48b_ff56;
const NRF52840: u32 = 0xada5_2840;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Profile {
    Rp2040,
    NiceNanoS140V6,
    NiceNanoS140V7,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rp2040 => "RP2040 · RPI-RP2",
            Self::NiceNanoS140V6 => "nice!nano · nRF52840 · S140 v6",
            Self::NiceNanoS140V7 => "nice!nano · nRF52840 · S140 v7",
        }
    }

    fn start(self) -> u32 {
        match self {
            Self::Rp2040 => 0x1000_0000,
            Self::NiceNanoS140V6 => 0x26000,
            Self::NiceNanoS140V7 => 0x27000,
        }
    }

    fn end(self) -> u32 {
        match self {
            // Limit RP2040 to the first 2 MiB. The ROM does not report actual capacity.
            Self::Rp2040 => 0x1020_0000,
            // Keep out of ZMK settings and bootloader partitions.
            Self::NiceNanoS140V6 | Self::NiceNanoS140V7 => 0xec000,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ImageInfo {
    pub profile: Profile,
    pub family_id: u32,
    pub start_address: u32,
    pub payload_bytes: usize,
    pub blocks: usize,
    pub sha256: String,
}

// Keep the reviewed bytes in memory. Never reopen a potentially changed source at flash time.
#[derive(Debug)]
pub struct Image {
    info: ImageInfo,
    bytes: Vec<u8>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

// RP2040 ROM boot2 CRC-32, non-reflected with initial value 0xffffffff.
fn boot_crc(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &b in bytes {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc >> 31 == 1 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}

impl Image {
    pub fn info(&self) -> &ImageInfo {
        &self.info
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("uf2"))
        {
            return Err(invalid("请解压后选择 .uf2 文件"));
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid("请选择普通固件文件"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
        Self::parse(bytes)
    }

    fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        if !(2 * BLOCK..=MAX_FILE).contains(&bytes.len()) || !bytes.len().is_multiple_of(BLOCK) {
            return Err(invalid(
                "UF2 长度异常，文件须为完整的 512 字节块且不超过 4 MiB",
            ));
        }
        let family_id = word(&bytes, 28);
        let profile = match (family_id, word(&bytes, 12)) {
            (RP2040, 0x1000_0000) => Profile::Rp2040,
            (NRF52840, 0x26000) => Profile::NiceNanoS140V6,
            (NRF52840, 0x27000) => Profile::NiceNanoS140V7,
            _ => {
                return Err(invalid(
                    "不支持此 UF2 芯片系列或起始地址，仅接受 RP2040 和指定的 nRF52840 应用固件",
                ));
            }
        };
        let blocks = bytes.len() / BLOCK;
        let payload_bytes = blocks * PAYLOAD;
        let end = profile.start() + payload_bytes as u32;
        if end > profile.end() {
            return Err(invalid("固件超出允许的应用区，拒绝写入"));
        }
        for (i, b) in bytes.as_chunks::<BLOCK>().0.iter().enumerate() {
            if word(b, 0) != 0x0a32_4655 || word(b, 4) != 0x9e5d_5157 || word(b, 508) != 0x0ab1_6f30
            {
                return Err(invalid("UF2 块标识损坏"));
            }
            if word(b, 8) != 0x2000 || word(b, 28) != family_id || word(b, 16) != PAYLOAD as u32 {
                return Err(invalid("需要同一芯片系列的标准 UF2 应用块，每块 256 字节"));
            }
            if word(b, 20) != i as u32
                || word(b, 24) != blocks as u32
                || word(b, 12) != profile.start() + (i * PAYLOAD) as u32
            {
                return Err(invalid("UF2 块数、顺序或地址不连续，拒绝写入"));
            }
        }
        let (vectors, ram_end) = if profile == Profile::Rp2040 {
            if boot_crc(&bytes[32..284]) != word(&bytes, 284) {
                return Err(invalid("RP2040 的 boot2 校验失败"));
            }
            (BLOCK + 32, 0x2004_2000)
        } else {
            (32, 0x2004_0000)
        };
        let sp = word(&bytes, vectors);
        let reset = word(&bytes, vectors + 4);
        let code_start = profile.start() + if profile == Profile::Rp2040 { 256 } else { 0 };
        if sp <= 0x2000_0000
            || sp > ram_end
            || !sp.is_multiple_of(4)
            || reset & 1 == 0
            || !(code_start + 8..end).contains(&(reset & !1))
        {
            return Err(invalid("固件的初始栈或复位入口无效"));
        }
        Ok(Self {
            info: ImageInfo {
                profile,
                family_id,
                start_address: profile.start(),
                payload_bytes,
                blocks,
                sha256: format!("{:x}", Sha256::digest(&bytes)),
            },
            bytes,
        })
    }
}

#[cfg(test)]
mod tests;
