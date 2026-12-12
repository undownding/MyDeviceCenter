//! Windows UF2 mass-storage bootloaders only. Never accept a user-supplied
//! output path or use the hardware service to access a removable drive.
use super::{Image, Profile, invalid};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_WRITE_THROUGH, GetDriveTypeW, GetLogicalDrives,
        GetVolumeInformationW, GetVolumeNameForVolumeMountPointW,
    },
    System::WindowsProgramming::DRIVE_REMOVABLE,
};

#[derive(Debug, PartialEq, Eq)]
struct Volume {
    letter: char,
    root: PathBuf,
    serial: u32,
    label: String,
}

impl Volume {
    fn find(letter: char) -> Option<Self> {
        let path = [letter as u16, b':' as u16, b'\\' as u16, 0];
        let mut label = [0u16; 64];
        let mut guid = [0u16; 64];
        let mut fs = [0u16; 32];
        let mut serial = 0;
        // SAFETY: the drive path is NUL terminated and all buffers are valid
        // for the sizes given, in UTF-16 code units.
        unsafe {
            if GetDriveTypeW(path.as_ptr()) != DRIVE_REMOVABLE
                || GetVolumeInformationW(
                    path.as_ptr(),
                    label.as_mut_ptr(),
                    label.len() as u32,
                    &mut serial,
                    null_mut(),
                    null_mut(),
                    fs.as_mut_ptr(),
                    fs.len() as u32,
                ) == 0
                || GetVolumeNameForVolumeMountPointW(
                    path.as_ptr(),
                    guid.as_mut_ptr(),
                    guid.len() as u32,
                ) == 0
            {
                return None;
            }
        }
        fn decode(buf: &[u16]) -> Option<String> {
            String::from_utf16(&buf[..buf.iter().position(|&c| c == 0)?]).ok()
        }
        let label = decode(&label)?.trim_end().to_ascii_uppercase();
        if !matches!(label.as_str(), "RPI-RP2" | "NICENANO")
            || !matches!(decode(&fs)?.as_str(), "FAT" | "FAT32")
        {
            return None;
        }
        Some(Self {
            letter,
            root: PathBuf::from(decode(&guid)?),
            serial,
            label,
        })
    }

    fn unique() -> io::Result<Self> {
        // SAFETY: GetLogicalDrives takes no pointers and returns a bit mask.
        let drives = unsafe { GetLogicalDrives() };
        if drives == 0 {
            return Err(io::Error::last_os_error());
        }
        let matches = ('A'..='Z')
            .filter(|&c| drives & (1 << (c as u32 - 'A' as u32)) != 0)
            .filter_map(Self::find);
        Self::require_one(matches)
    }

    fn require_one(mut matches: impl Iterator<Item = Self>) -> io::Result<Self> {
        let device = matches.next().ok_or_else(|| {
            invalid("未发现 RPI-RP2 或 NICENANO 引导盘，请按键盘说明进入 USB 引导模式")
        })?;
        if matches.next().is_some() {
            return Err(invalid(
                "检测到多个候选引导盘，请只连接本次要刷写的一台或一侧",
            ));
        }
        Ok(device)
    }
}

fn identify(label: &str, data: &str) -> Option<Profile> {
    if !data.lines().next()?.starts_with("UF2 Bootloader ") {
        return None;
    }
    let field = |key: &str| {
        let mut values = data
            .lines()
            .filter_map(|l| l.strip_prefix(key).map(str::trim));
        let value = values.next()?;
        values.next().is_none().then_some(value)
    };
    match (label, field("Board-ID:")?, field("Model:")?) {
        ("RPI-RP2", "RPI-RP2", "Raspberry Pi RP2") => Some(Profile::Rp2040),
        ("NICENANO", "nRF52840-nicenano", "nice!nano") => {
            let version = field("SoftDevice:")?.strip_prefix("S140 ")?;
            let version = version.strip_prefix("version ").unwrap_or(version);
            let mut numbers = version.split('.');
            let major = numbers.next()?;
            numbers.next()?.parse::<u8>().ok()?;
            numbers.next()?.parse::<u8>().ok()?;
            if numbers.next().is_some() {
                return None;
            }
            match major {
                "6" => Some(Profile::NiceNanoS140V6),
                "7" => Some(Profile::NiceNanoS140V7),
                _ => None,
            }
        }
        _ => None,
    }
}

fn read_marker(file: &mut File) -> io::Result<String> {
    file.rewind()?;
    let mut data = String::new();
    file.take(4097).read_to_string(&mut data)?;
    if data.len() > 4096 || data.contains('\0') {
        return Err(invalid("引导盘信息格式异常"));
    }
    Ok(data)
}

/// A one-use reference to a specific, currently mounted bootloader.
pub struct Bootloader {
    volume: Volume,
    profile: Profile,
    info: String,
    marker: File,
}

impl Bootloader {
    pub fn detect() -> io::Result<Self> {
        let volume = Volume::unique()?;
        let mut marker = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(volume.root.join("INFO_UF2.TXT"))
            .map_err(|_| invalid("无法读取引导盘根目录的 INFO_UF2.TXT"))?;
        let info = read_marker(&mut marker)?;
        let profile = identify(&volume.label, &info)
            .ok_or_else(|| invalid("引导盘型号、Board-ID 或 SoftDevice 版本不受支持"))?;
        Ok(Self {
            volume,
            profile,
            info,
            marker,
        })
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    pub fn letter(&self) -> char {
        self.volume.letter
    }

    /// Only called after the desktop has shown the exact image and asked for confirmation.
    /// Successful host I/O does not prove the keyboard rebooted into this firmware.
    pub fn transfer(mut self, image: Image) -> io::Result<()> {
        let current = Self::detect()?;
        let pinned =
            read_marker(&mut self.marker).map_err(|_| invalid("原引导盘已断开，请重新检测"))?;
        if pinned != self.info {
            return Err(invalid("原引导盘信息已变化，请重新检测"));
        }
        checked_transfer(
            &image,
            &self.volume,
            &current.volume,
            &self.info,
            &current.info,
            || {
                // Write via the previously reviewed volume GUID, not a reusable drive letter.
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .share_mode(0)
                    .custom_flags(FILE_FLAG_WRITE_THROUGH)
                    .open(self.volume.root.join("MDC.UF2"))
            },
        )
    }
}

fn checked_transfer(
    image: &Image,
    expected: &Volume,
    current: &Volume,
    expected_info: &str,
    info: &str,
    open: impl FnOnce() -> io::Result<File>,
) -> io::Result<()> {
    if expected != current
        || expected_info != info
        || identify(&current.label, info) != Some(image.info.profile)
    {
        return Err(invalid("引导盘已变化或与固件不匹配，未写入"));
    }
    let mut file =
        open().map_err(|e| io::Error::other(format!("无法新建 MDC.UF2，未写入。{e}")))?;
    file.write_all(&image.bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| {
            io::Error::other(format!(
                "传输结果不确定，请等待设备重启并检查键盘，切勿直接重试。{e}"
            ))
        })
}

#[cfg(test)]
mod tests;
