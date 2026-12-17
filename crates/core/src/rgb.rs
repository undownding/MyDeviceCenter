//! Native, model-specific RGB output. Never open a keyboard input collection.
//! Protocol references and tested devices are documented in docs/hardware-controls.md.
use hidapi::{HidApi, HidDevice};
use serde::{Deserialize, Serialize};
mod cherry;
pub mod logitech;
pub use cherry::TKL_KEYS;
use std::{io, marker::PhantomData, ptr::null};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_SERVICE_DOES_NOT_EXIST, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    System::{
        Services::{
            CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
            SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_STOPPED,
        },
        Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

#[derive(Clone, Copy)]
enum Device {
    Board,
    Cherry,
}

// OpenRGB's Aura mainboard family only. Addressable-only controllers, ROG
// Terminal and coolers have different layouts. 19AF is a composite device.
pub fn aura_mainboard(vid: u16, pid: u16, page: u16, usage: u16) -> bool {
    vid == 0x0b05
        && match pid {
            0x19af => (page, usage) == (0xff72, 0x00a1),
            0x18f3 | 0x1939 | 0x1aa6 | 0x1bed => page >= 0xff00,
            _ => false,
        }
}

impl Device {
    fn matches_report(self, desc: &[u8]) -> bool {
        // Windows reconstructs a short vendor descriptor for these collections.
        // The second CHERRY collection has the same usage but only 8 payload bytes.
        let (report, size) = match self {
            Self::Board => (0xec, 64),
            Self::Cherry => (4, 63),
        };
        let mut items = desc.iter().copied();
        let (mut id, mut width, mut count) = (0, 0, 0);
        let (mut input, mut output) = (false, false);
        while let Some(tag) = items.next() {
            // Only short items from our known, single-report vendor collections.
            let len = match tag & 3 {
                3 => 4,
                n => n as usize,
            };
            let mut value = [0; 4];
            for v in &mut value[..len] {
                let Some(b) = items.next() else { return false };
                *v = b;
            }
            let value = u32::from_le_bytes(value);
            match tag & 0xfc {
                0x84 => id = value,
                0x74 => width = value,
                0x94 => count = value,
                0x80 | 0x90 => {
                    if (id, width, count) != (report, 8, size) || value & 1 != 0 {
                        return false;
                    }
                    if tag & 0xfc == 0x80 {
                        input = true
                    } else {
                        output = true
                    }
                }
                0xfc | 0xa4 | 0xb4 => return false,
                _ => {}
            }
        }
        input && output
    }

    fn open(self) -> io::Result<HidDevice> {
        let api = HidApi::new().map_err(io::Error::other)?;
        let mut found = None;
        for info in api.device_list().filter(|d| match self {
            Self::Board => aura_mainboard(d.vendor_id(), d.product_id(), d.usage_page(), d.usage()),
            Self::Cherry => {
                (d.vendor_id(), d.product_id(), d.usage_page(), d.usage())
                    == (0x046a, 0x01bc, 0xff1c, 0x0092)
            }
        }) {
            let dev = info.open_device(&api).map_err(io::Error::other)?;
            let mut desc = [0; 4096];
            let n = dev
                .get_report_descriptor(&mut desc)
                .map_err(io::Error::other)?;
            if !self.matches_report(&desc[..n]) {
                continue;
            }
            if found.replace(dev).is_some() {
                return Err(io::Error::other(
                    "发现多个相同灯控接口，请只连接一个目标设备",
                ));
            }
        }
        found.ok_or_else(|| io::Error::other("未找到匹配的灯控 HID 报告"))
    }
}

pub(crate) const SMBUS_LOCK_TIMEOUT_MS: u32 = 280;
const SMBUS_MUTEX_NAME: *const u16 = windows_sys::w!("Global\\Access_SMBUS.HTP.Method");

/// Reusable Windows named mutex handle so periodic SMBus frames do not
/// recreate and close a kernel handle on every tick.
pub(crate) struct MutexHandle(HANDLE);

// SAFETY: A Windows mutex handle may move across threads while unlocked;
// lock()/release() on the same thread is enforced by `MutexGuard: !Send`.
unsafe impl Send for MutexHandle {}

pub(crate) struct MutexGuard<'a> {
    handle: &'a MutexHandle,
    _not_send: PhantomData<*mut ()>,
}

impl MutexHandle {
    pub(crate) fn smbus() -> io::Result<Self> {
        Self::open(SMBUS_MUTEX_NAME)
    }

    pub(crate) fn open(name: *const u16) -> io::Result<Self> {
        // SAFETY: callers pass a static UTF-16 NUL-terminated mutex name.
        let h = unsafe { CreateMutexW(null(), 0, name) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(h))
    }

    pub(crate) fn lock(&self, timeout_ms: u32) -> io::Result<MutexGuard<'_>> {
        // SAFETY: self.0 is a live owned handle; MutexGuard is !Send so
        // ReleaseMutex always runs on the acquiring thread.
        match unsafe { WaitForSingleObject(self.0, timeout_ms) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(MutexGuard {
                handle: self,
                _not_send: PhantomData,
            }),
            WAIT_TIMEOUT => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "灯控设备正被占用",
            )),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for MutexGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: acquired on this thread and MutexGuard is !Send.
        unsafe { ReleaseMutex(self.handle.0) };
    }
}

impl Drop for MutexHandle {
    fn drop(&mut self) {
        // SAFETY: owned mutex handle opened in MutexHandle::open.
        unsafe { CloseHandle(self.0) };
    }
}

// Keep the Windows mutex on the same thread for the lifetime of the HID handle.
pub(crate) struct Lease(HANDLE);
impl Lease {
    pub(crate) fn take(name: *const u16) -> io::Result<Self> {
        Self::take_timeout(name, 200)
    }

    pub(crate) fn take_timeout(name: *const u16, timeout_ms: u32) -> io::Result<Self> {
        // SAFETY: callers pass a static UTF-16 NUL-terminated mutex name.
        unsafe {
            let h = CreateMutexW(null(), 0, name);
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            match WaitForSingleObject(h, timeout_ms) {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(h)),
                WAIT_TIMEOUT => {
                    CloseHandle(h);
                    Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "灯控设备正被占用",
                    ))
                }
                _ => {
                    let err = io::Error::last_os_error();
                    CloseHandle(h);
                    Err(err)
                }
            }
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and was acquired on this thread.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

/// Query service state only. The application never stops or starts vendor services.
pub fn lighting_service_active() -> io::Result<bool> {
    service_active(windows_sys::w!("LightingService"))
}

pub(crate) fn service_active(name: *const u16) -> io::Result<bool> {
    // SAFETY: both handles are checked on open and closed on all return paths;
    // callers pass a static UTF-16 NUL-terminated service name.
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(io::Error::last_os_error());
        }
        let svc = OpenServiceW(scm, name, SERVICE_QUERY_STATUS);
        let err = io::Error::last_os_error();
        CloseServiceHandle(scm);
        if svc.is_null() {
            return if err.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
                Ok(false)
            } else {
                Err(err)
            };
        }
        let mut status = std::mem::zeroed();
        let ok = QueryServiceStatus(svc, &mut status);
        let err = io::Error::last_os_error();
        CloseServiceHandle(svc);
        if ok == 0 {
            return Err(err);
        }
        Ok(status.dwCurrentState != SERVICE_STOPPED)
    }
}

pub(crate) fn send(dev: &HidDevice, data: &[u8]) -> io::Result<()> {
    let n = dev.write(data).map_err(io::Error::other)?;
    // hidapi windows-native returns zero for synchronous WriteFile success.
    if n != 0 && n != data.len() {
        return Err(io::Error::other("HID 报告未完整发送"));
    }
    Ok(())
}

fn exchange<const N: usize>(dev: &HidDevice, request: [u8; N]) -> io::Result<[u8; N]> {
    send(dev, &request)?;
    let mut reply = [0; N];
    let n = dev
        .read_timeout(&mut reply, 650)
        .map_err(io::Error::other)?;
    if n != N || reply[0] != request[0] {
        return Err(io::Error::other(format!(
            "HID 回复超时或长度不符 ({n}/{N})"
        )));
    }
    Ok(reply)
}

#[derive(Clone, Copy, Debug)]
pub enum KeyboardMode {
    Static,
    Breathing,
    Custom,
    Spectrum,
    Wave,
    Off,
}

fn checked_cherry_report(mut p: [u8; 64]) -> [u8; 64] {
    let sum: u16 = p[3..].iter().map(|&v| v as u16).sum();
    p[1..3].copy_from_slice(&sum.to_le_bytes());
    p
}

fn cherry_read(offset: u8, len: u8) -> [u8; 64] {
    let mut p = [0; 64];
    p[..6].copy_from_slice(&[4, 0, 0, 5, len, offset]);
    checked_cherry_report(p)
}

fn cherry_packet(mode: KeyboardMode, rgb: u32, brightness: u8, speed: u8) -> [u8; 64] {
    let level = ((brightness.min(100) as u16 * 4).div_ceil(100)) as u8;
    let rate = 4 - (speed.min(100) as u16 * 4 / 100) as u8;
    let pattern = match mode {
        KeyboardMode::Static | KeyboardMode::Off => 3,
        KeyboardMode::Breathing => 2,
        KeyboardMode::Custom => 8,
        KeyboardMode::Spectrum => 1,
        KeyboardMode::Wave => 0,
    };
    let level = if matches!(mode, KeyboardMode::Off) {
        0
    } else {
        level
    };
    let [_, r, g, b] = rgb.to_be_bytes();
    let mut p = [0; 64];
    p[0] = 4;
    p[3..17].copy_from_slice(&[6, 9, 0, 0, 0x55, 0, pattern, level, rate, 0, 0, r, g, b]);
    checked_cherry_report(p)
}

/// Stored CHERRY configuration. Neither level nor delay measures the current animation frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardSettings {
    pub effect_id: u8,
    pub brightness_level: u8,
    pub delay_level: u8,
    pub rgb: u32,
    pub lights_off: bool,
}

impl KeyboardSettings {
    fn decode(config: [u8; 64], off: [u8; 64]) -> io::Result<Self> {
        // On 01BC/0102 the reply echoes the request checksum, not a sum over the returned data.
        if config[..8] != cherry_read(0, 9)[..8]
            || off[..8] != cherry_read(0x15, 1)[..8]
            || config[8] != 0
            || config[10] > 4
            || config[11] > 4
            || off[8] > 1
        {
            return Err(io::Error::other("CHERRY 灯效配置回复不匹配"));
        }
        Ok(Self {
            effect_id: config[9],
            brightness_level: config[10],
            delay_level: config[11],
            rgb: u32::from_be_bytes([0, config[14], config[15], config[16]]),
            lights_off: off[8] != 0,
        })
    }
}

pub struct Keyboard {
    dev: HidDevice,
    _lease: Lease,
}

impl Keyboard {
    /// Read-only USB HID presence check without claiming the device or sending reports.
    pub fn connected() -> bool {
        HidApi::new().is_ok_and(|api| {
            api.device_list().any(|d| {
                (d.vendor_id(), d.product_id(), d.usage_page(), d.usage())
                    == (0x046a, 0x01bc, 0xff1c, 0x0092)
            })
        })
    }

    pub fn open() -> io::Result<Self> {
        let lease = Lease::take(windows_sys::w!("Local\\MyDeviceCenter-Cherry-01BC"))?;
        Ok(Self {
            dev: Device::Cherry.open()?,
            _lease: lease,
        })
    }

    /// Read only the lighting header and off flag. No mode change or write session.
    pub fn settings(&self) -> io::Result<KeyboardSettings> {
        let config = exchange(&self.dev, cherry_read(0, 9))?;
        let off = exchange(&self.dev, cherry_read(0x15, 1))?;
        KeyboardSettings::decode(config, off)
    }

    pub fn set(&self, mode: KeyboardMode, rgb: u32, brightness: u8, speed: u8) -> io::Result<()> {
        let reply = exchange(&self.dev, cherry_packet(mode, rgb, brightness, speed))?;
        if reply[3] != 6 {
            return Err(io::Error::other(format!(
                "CHERRY 回复与灯效命令不匹配 ({:02X?})",
                &reply[..9]
            )));
        }
        Ok(())
    }

    /// The frame already includes brightness. Keep the four-step hardware level fixed.
    pub fn show(&self, rgb: u32) -> io::Result<()> {
        self.set(KeyboardMode::Static, rgb, 100, 50)
    }
}

pub fn set_keyboard(mode: KeyboardMode, rgb: u32, brightness: u8, speed: u8) -> io::Result<()> {
    Keyboard::open()?.set(mode, rgb, brightness, speed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Fixed,
    Strip(u8),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Layout {
    pub firmware: String,
    pub fixed_leds: u8,
    pub rgb_headers: u8,
    pub strips: u8,
}
impl Layout {
    fn decode(fw: [u8; 65], cfg: [u8; 65]) -> io::Result<Self> {
        if fw[..2] != [0xec, 2] || cfg[..2] != [0xec, 0x30] {
            return Err(io::Error::other("主板固件或分区回复不匹配"));
        }
        let bytes = &fw[2..18];
        let end = bytes.iter().position(|&x| x == 0).unwrap_or(bytes.len());
        if end == 0
            || !bytes[..end]
                .iter()
                .all(|b| b.is_ascii_graphic() || *b == b' ')
        {
            return Err(io::Error::other("无法识别主板灯控固件"));
        }
        let data = &cfg[4..64];
        let fixed_leds = data[0x1b];
        let strips = data[2];
        if strips > 4 || fixed_leds > 20 || fixed_leds + strips == 0 {
            return Err(io::Error::other("主板灯光分区数量异常"));
        }
        Ok(Self {
            firmware: String::from_utf8_lossy(&bytes[..end]).into_owned(),
            fixed_leds,
            rgb_headers: if data[0x1d] <= fixed_leds {
                data[0x1d]
            } else {
                0
            },
            strips,
        })
    }

    fn channels(&self, zone: Zone) -> io::Result<(u8, u8)> {
        let reverse = self.firmware.starts_with("AULA3-AR32");
        match zone {
            Zone::Fixed if self.fixed_leds > 0 => Ok((if reverse { self.strips } else { 0 }, 4)),
            Zone::Strip(i) if i < self.strips => {
                Ok((i + u8::from(!reverse && self.fixed_leds > 0), i))
            }
            _ => Err(io::Error::other("固件未报告该灯光分区")),
        }
    }
}

pub struct Board {
    dev: HidDevice,
    layout: Layout,
    direct: u8,
    argb_ready: bool,
    _lease: Lease,
}

fn request(op: u8) -> [u8; 65] {
    let mut p = [0; 65];
    p[..2].copy_from_slice(&[0xec, op]);
    p
}

fn frame(channel: u8, offset: u8, colors: &[u32], last: bool) -> [u8; 65] {
    let mut p = request(0x40);
    p[2] = channel | if last { 0x80 } else { 0 };
    p[3] = offset;
    p[4] = colors.len() as u8;
    for (dst, rgb) in p[5..].as_chunks_mut::<3>().0.iter_mut().zip(colors) {
        dst.copy_from_slice(&rgb.to_be_bytes()[1..]);
    }
    p
}

pub(crate) fn available() -> io::Result<()> {
    if lighting_service_active()? {
        return Err(io::Error::other(
            "LightingService 正在运行，请暂停后重试主板灯光",
        ));
    }
    Ok(())
}

impl Board {
    pub fn open() -> io::Result<Self> {
        available()?;
        let lease = Lease::take(windows_sys::w!("Global\\asusaurausb"))?;
        let dev = Device::Board.open()?;
        let fw = exchange(&dev, request(0x82))?;
        let cfg = exchange(&dev, request(0xb0))?;
        let layout = Layout::decode(fw, cfg)?;
        Ok(Self {
            dev,
            layout,
            direct: 0,
            argb_ready: false,
            _lease: lease,
        })
    }
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Diagnostic native static output, to distinguish direct-mode failures
    /// from an unresponsive header. Never commits a saved/shutdown profile.
    pub fn show_static(&self, zone: Zone, color: u32) -> io::Result<()> {
        available()?;
        for packet in static_packets(&self.layout, zone, color)? {
            send(&self.dev, &packet)?;
        }
        Ok(())
    }

    /// Diagnostic ARGB effect command, separate from the mainboard 0x35 path.
    pub fn show_argb_static(&self, header: u8, color: u32) -> io::Result<()> {
        available()?;
        let (channel, _) = self.layout.channels(Zone::Strip(header))?;
        let mut p = request(0x3b);
        p[2] = channel;
        p[4] = 1;
        p[5..8].copy_from_slice(&color.to_be_bytes()[1..]);
        send(&self.dev, &p)
    }

    /// Change the selected live zone only. No profile commit or shutdown writes.
    pub fn show(&mut self, zone: Zone, colors: &[u32]) -> io::Result<()> {
        available()?;
        write_board(
            &self.layout,
            zone,
            colors,
            &mut self.direct,
            &mut self.argb_ready,
            |p| send(&self.dev, p),
        )
    }
}

fn static_packets(layout: &Layout, zone: Zone, color: u32) -> io::Result<[[u8; 65]; 2]> {
    let (channel, _) = layout.channels(zone)?;
    let (start, count) = match zone {
        Zone::Fixed => (0, layout.fixed_leds),
        Zone::Strip(i) => (layout.fixed_leds + i, 1),
    };
    if count == 0 || start + count > 16 {
        return Err(io::Error::other("原生恒亮颜色掩码超出范围"));
    }
    let mut mode = request(0x35);
    mode[2] = channel;
    mode[5] = 1;
    let mask = (((1u32 << count) - 1) << start) as u16;
    let mut pixels = request(0x36);
    pixels[2..4].copy_from_slice(&mask.to_be_bytes());
    for i in start..start + count {
        let offset = 5 + i as usize * 3;
        pixels[offset..offset + 3].copy_from_slice(&color.to_be_bytes()[1..]);
    }
    Ok([mode, pixels])
}

fn write_board(
    layout: &Layout,
    zone: Zone,
    colors: &[u32],
    direct: &mut u8,
    argb_ready: &mut bool,
    mut transmit: impl FnMut(&[u8; 65]) -> io::Result<()>,
) -> io::Result<()> {
    let (mode_channel, direct_channel) = layout.channels(zone)?;
    if colors.is_empty()
        || colors.len() > 120
        || (zone == Zone::Fixed && colors.len() != layout.fixed_leds as usize)
    {
        return Err(io::Error::other("灯珠数量与当前分区不匹配"));
    }
    if matches!(zone, Zone::Strip(_)) && !*argb_ready {
        // Aura mainboards need Gen1 addressing before direct ARGB frames.
        // Keep Board::open read-only; initialize only on an explicit write.
        let mut p = request(0x52);
        p[2] = 0x53;
        p[4] = 1;
        transmit(&p)?;
        *argb_ready = true;
    }
    if *direct & (1 << direct_channel) == 0 {
        let mut p = request(0x35);
        p[2] = mode_channel;
        p[5] = 0xff;
        transmit(&p)?;
        *direct |= 1 << direct_channel;
    }
    for (idx, chunk) in colors.chunks(20).enumerate() {
        let offset = idx * 20;
        transmit(&frame(
            direct_channel,
            offset as u8,
            chunk,
            offset + chunk.len() == colors.len(),
        ))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aura_mainboard_filter_excludes_non_board_and_input_collections() {
        for pid in [0x18f3, 0x1939, 0x19af, 0x1aa6, 0x1bed] {
            assert!(aura_mainboard(0x0b05, pid, 0xff72, 0xa1));
            assert!(!aura_mainboard(0x0b05, pid, 1, 6));
            assert!(!aura_mainboard(1, pid, 0xff72, 0xa1));
        }
        assert!(!aura_mainboard(0x0b05, 0x19af, 0xff72, 1));
        for pid in [0x1867, 0x18a5, 0x1b29, 0xffff] {
            assert!(!aura_mainboard(0x0b05, pid, 0xff72, 0xa1));
        }
    }
    fn ar32_0304() -> Layout {
        let mut fw = request(2);
        fw[2..17].copy_from_slice(b"AULA3-AR32-0304");
        let mut cfg = request(0x30);
        cfg[6] = 3;
        cfg[4 + 0x1b] = 4;
        cfg[4 + 0x1d] = 2;
        Layout::decode(fw, cfg).unwrap()
    }

    #[test]
    fn argb_initializes_gen1_before_selected_channels_and_reuses_it() {
        let layout = ar32_0304();
        let (mut direct, mut ready) = (0, false);
        let mut packets = Vec::new();
        for i in 0..3 {
            write_board(
                &layout,
                Zone::Strip(i),
                &[0x00b8ff; 21],
                &mut direct,
                &mut ready,
                |p| {
                    packets.push(*p);
                    Ok(())
                },
            )
            .unwrap();
        }
        assert_eq!(&packets[0][..6], &[0xec, 0x52, 0x53, 0, 1, 0]);
        assert_eq!(packets.iter().filter(|p| p[1] == 0x52).count(), 1);
        for i in 0..3 {
            let start = 1 + i * 3;
            assert_eq!(&packets[start][..6], &[0xec, 0x35, i as u8, 0, 0, 0xff]);
            assert_eq!(&packets[start + 1][..5], &[0xec, 0x40, i as u8, 0, 20]);
            assert_eq!(
                &packets[start + 2][..8],
                &[0xec, 0x40, 0x80 | i as u8, 20, 1, 0, 0xb8, 0xff]
            );
        }
        packets.clear();
        write_board(
            &layout,
            Zone::Strip(1),
            &[0; 20],
            &mut direct,
            &mut ready,
            |p| {
                packets.push(*p);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(&packets[0][..5], &[0xec, 0x40, 0x81, 0, 20]);
    }

    #[test]
    fn failed_gen1_is_retried_and_invalid_zones_never_send() {
        let layout = ar32_0304();
        let (mut direct, mut ready) = (0, false);
        assert!(
            write_board(
                &layout,
                Zone::Strip(0),
                &[1],
                &mut direct,
                &mut ready,
                |_| Err(io::Error::other("disconnected"))
            )
            .is_err()
        );
        assert!(!ready);
        assert_eq!(direct, 0);
        for (zone, colors) in [
            (Zone::Strip(3), vec![1]),
            (Zone::Strip(0), vec![]),
            (Zone::Fixed, vec![1]),
        ] {
            assert!(
                write_board(&layout, zone, &colors, &mut direct, &mut ready, |_| panic!(
                    "invalid request sent"
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn native_diagnostic_addresses_argb_after_fixed_zone_without_committing() {
        let layout = ar32_0304();
        for i in 0..3 {
            let [mode, pixels] = static_packets(&layout, Zone::Strip(i), 0x00b8ff).unwrap();
            assert_eq!(&mode[..6], &[0xec, 0x35, i, 0, 0, 1]);
            assert_eq!(u16::from_be_bytes([pixels[2], pixels[3]]), 1 << (4 + i));
            assert_eq!(
                &pixels[5 + (4 + i as usize) * 3..8 + (4 + i as usize) * 3],
                &[0, 0xb8, 0xff]
            );
            assert_eq!(pixels[1], 0x36);
            assert_eq!(pixels[4], 0);
        }
    }
    #[test]
    fn same_usage_does_not_select_the_small_cherry_collection() {
        let desc = |id, count| {
            [
                0x85, id, 0x75, 8, 0x95, count, 0x81, 0, 0x95, count, 0x91, 0, 0xc0,
            ]
        };
        assert!(Device::Cherry.matches_report(&desc(4, 63)));
        assert!(!Device::Cherry.matches_report(&desc(5, 8)));
        assert!(!Device::Cherry.matches_report(&desc(4, 8)));
        assert!(!Device::Cherry.matches_report(&desc(4, 63)[..11]));
        assert!(Device::Board.matches_report(&desc(0xec, 64)));
        assert!(!Device::Board.matches_report(&desc(4, 63)));
    }
    #[test]
    fn native_breathing_reports_configured_levels() {
        let mut config = cherry_read(0, 9);
        let off = cherry_read(0x15, 1);
        assert_eq!(&config[..8], &[4, 14, 0, 5, 9, 0, 0, 0]);
        assert_eq!(&off[..8], &[4, 27, 0, 5, 1, 0x15, 0, 0]);
        assert!(config[8..].iter().chain(&off[8..]).all(|&b| b == 0));
        config[8..17].copy_from_slice(&[0, 2, 4, 2, 0, 0, 0xff, 0x44, 0]);
        assert_eq!(
            KeyboardSettings::decode(config, off).unwrap(),
            KeyboardSettings {
                effect_id: 2,
                brightness_level: 4,
                delay_level: 2,
                rgb: 0xff4400,
                lights_off: false,
            }
        );
        for (i, value) in [(3, 6), (4, 8), (5, 1), (7, 0xff), (8, 1), (10, 5), (11, 5)] {
            let mut invalid = config;
            invalid[i] = value;
            assert!(KeyboardSettings::decode(invalid, off).is_err());
        }
        assert!(KeyboardSettings::decode(config, config).is_err());
    }
    #[test]
    fn static_cyan_has_one_valid_parameter_packet() {
        let p = cherry_packet(KeyboardMode::Static, 0x00d8ff, 25, 50);
        assert_eq!(p[0], 4);
        assert_eq!(
            &p[3..17],
            &[6, 9, 0, 0, 0x55, 0, 3, 1, 2, 0, 0, 0, 0xd8, 0xff]
        );
        assert_eq!(u16::from_le_bytes([p[1], p[2]]), 0x241);
        assert!(p[17..].iter().all(|&v| v == 0));
        assert_eq!(cherry_packet(KeyboardMode::Off, 0xffffff, 100, 50)[10], 0);
    }
    #[test]
    fn ar32_0309_has_no_separate_onboard_zone() {
        let mut fw = request(2);
        fw[2..17].copy_from_slice(b"AULA3-AR32-0309");
        let mut cfg = request(0x30);
        cfg[6] = 3;
        let l = Layout::decode(fw, cfg).unwrap();
        assert!(l.channels(Zone::Fixed).is_err());
        for i in 0..3 {
            assert_eq!(l.channels(Zone::Strip(i)).unwrap(), (i, i))
        }
        assert!(l.channels(Zone::Strip(3)).is_err());
        cfg[6] = 0xff;
        assert!(Layout::decode(fw, cfg).is_err());
        assert!(Layout::decode(fw, request(0xb0)).is_err());
    }
    #[test]
    fn direct_frames_latch_only_the_last_chunk() {
        let a = frame(2, 0, &[0x401800; 20], false);
        let b = frame(2, 20, &[0x112233], true);
        assert_eq!(&a[..5], &[0xec, 0x40, 2, 0, 20]);
        assert_eq!(&a[62..], &[0x40, 0x18, 0]);
        assert_eq!(&b[..8], &[0xec, 0x40, 0x82, 20, 1, 0x11, 0x22, 0x33]);
        assert!(b[8..].iter().all(|&v| v == 0));
    }

    #[test]
    fn mutex_handle_reuses_handle_and_maps_contention_to_would_block() {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::sync::mpsc;

        let name: Vec<u16> = OsStr::new(&format!("Local\\MdcTestMutex-{}", std::process::id()))
            .encode_wide()
            .chain([0])
            .collect();
        let handle = MutexHandle::open(name.as_ptr()).unwrap();
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let name_bg = name.clone();
        let holder = std::thread::spawn(move || {
            let other = MutexHandle::open(name_bg.as_ptr()).unwrap();
            let _guard = other.lock(500).unwrap();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();

        let err = handle.lock(30).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        let lease_err = Lease::take_timeout(name.as_ptr(), 30).err().unwrap();
        assert_eq!(lease_err.kind(), io::ErrorKind::WouldBlock);

        release_tx.send(()).unwrap();
        holder.join().unwrap();

        // Reusable handle acquires cleanly twice in a row after contention clears.
        {
            let _g1 = handle.lock(100).unwrap();
        }
        {
            let _g2 = handle.lock(100).unwrap();
        }
    }
}
