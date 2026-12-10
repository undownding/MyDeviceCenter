//! Logitech PRO X TKL RAPID (046D:C35B) HID++ 2.0/4.2 RGB control.
//! Uses only the vendor HID++ long-report collection (UP=0xFF00, U=0x0002),
//! never keyboard input collections and never non-volatile/analog-key flash writes.
use super::{Lease, send};
use hidapi::{HidApi, HidDevice};
use std::{
    collections::BTreeMap,
    io, thread,
    time::{Duration, Instant},
};

pub const VENDOR_ID: u16 = 0x046d;
pub const PRODUCT_ID: u16 = 0xc35b;
pub const USAGE_PAGE: u16 = 0xff00;
pub const LONG_USAGE: u16 = 0x0002;
/// 5 illuminated top round keys (brightness + 4 media) + 87 ANSI TKL keys.
pub const PRO_X_RAPID_KEYS: usize = 92;

/// Visual & physical description of one illuminated key on PRO X TKL RAPID.
/// Coordinates are in keycap units across the 18.5u wide deck (y=0 is top bar,
/// main F-row starts at y=1.45 so horizontal gradients align top buttons with keys).
#[derive(Clone, Copy, Debug)]
pub struct KeyDef {
    pub label: &'static str,
    pub zone: u8,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub round: bool,
}

impl KeyDef {
    /// Normalized horizontal position in [0.0, 1.0] based on key center.
    pub fn x_norm(self) -> f32 {
        ((self.x + self.width * 0.5) / 18.5).clamp(0.0, 1.0)
    }
}

/// Verified against real PRO X TKL RAPID (046D:C35B, FW U1 70.04.B0020).
/// Order: 5 illuminated top round buttons (left to right), then 87 ANSI TKL keys
/// (left to right, top to bottom).
#[rustfmt::skip]
pub const PRO_X_RAPID_LAYOUT: [KeyDef; PRO_X_RAPID_KEYS] = [
    // Top bar illuminated round keys (Game Mode button, G logo, Caps indicator & volume roller are non-RGB)
    KeyDef { label: "亮",  zone: 150, x: 5.15,  y: 0.05, width: 0.80, round: true },
    KeyDef { label: "|<",  zone: 155, x: 11.15, y: 0.05, width: 0.80, round: true },
    KeyDef { label: ">||", zone: 152, x: 12.15, y: 0.05, width: 0.80, round: true },
    KeyDef { label: ">|",  zone: 154, x: 13.15, y: 0.05, width: 0.80, round: true },
    KeyDef { label: "静",  zone: 153, x: 14.15, y: 0.05, width: 0.80, round: true },

    // Row 0: F-row (16 keys)
    KeyDef { label: "ESC",  zone: 38, x: 0.0,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F1",   zone: 55, x: 2.0,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F2",   zone: 56, x: 3.0,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F3",   zone: 57, x: 4.0,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F4",   zone: 58, x: 5.0,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F5",   zone: 59, x: 6.5,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F6",   zone: 60, x: 7.5,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F7",   zone: 61, x: 8.5,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F8",   zone: 62, x: 9.5,  y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F9",   zone: 63, x: 11.0, y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F10",  zone: 64, x: 12.0, y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F11",  zone: 65, x: 13.0, y: 1.45, width: 1.0, round: false },
    KeyDef { label: "F12",  zone: 66, x: 14.0, y: 1.45, width: 1.0, round: false },
    KeyDef { label: "PRNT", zone: 67, x: 15.5, y: 1.45, width: 1.0, round: false },
    KeyDef { label: "LOCK", zone: 68, x: 16.5, y: 1.45, width: 1.0, round: false },
    KeyDef { label: "P/B",  zone: 69, x: 17.5, y: 1.45, width: 1.0, round: false },

    // Row 1: Number row (17 keys)
    KeyDef { label: "~",         zone: 50, x: 0.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "1",         zone: 27, x: 1.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "2",         zone: 28, x: 2.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "3",         zone: 29, x: 3.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "4",         zone: 30, x: 4.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "5",         zone: 31, x: 5.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "6",         zone: 32, x: 6.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "7",         zone: 33, x: 7.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "8",         zone: 34, x: 8.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "9",         zone: 35, x: 9.0,  y: 2.75, width: 1.0, round: false },
    KeyDef { label: "0",         zone: 36, x: 10.0, y: 2.75, width: 1.0, round: false },
    KeyDef { label: "-",         zone: 42, x: 11.0, y: 2.75, width: 1.0, round: false },
    KeyDef { label: "=",         zone: 43, x: 12.0, y: 2.75, width: 1.0, round: false },
    KeyDef { label: "Backspace", zone: 39, x: 13.0, y: 2.75, width: 2.0, round: false },
    KeyDef { label: "INS",       zone: 70, x: 15.5, y: 2.75, width: 1.0, round: false },
    KeyDef { label: "HOME",      zone: 71, x: 16.5, y: 2.75, width: 1.0, round: false },
    KeyDef { label: "PG▲",       zone: 72, x: 17.5, y: 2.75, width: 1.0, round: false },

    // Row 2: QWERTY row (17 keys)
    KeyDef { label: "TAB", zone: 40, x: 0.0,  y: 3.75, width: 1.5, round: false },
    KeyDef { label: "Q",   zone: 17, x: 1.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "W",   zone: 23, x: 2.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "E",   zone: 5,  x: 3.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "R",   zone: 18, x: 4.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "T",   zone: 20, x: 5.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "Y",   zone: 25, x: 6.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "U",   zone: 21, x: 7.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "I",   zone: 9,  x: 8.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "O",   zone: 15, x: 9.5,  y: 3.75, width: 1.0, round: false },
    KeyDef { label: "P",   zone: 16, x: 10.5, y: 3.75, width: 1.0, round: false },
    KeyDef { label: "[",   zone: 44, x: 11.5, y: 3.75, width: 1.0, round: false },
    KeyDef { label: "]",   zone: 45, x: 12.5, y: 3.75, width: 1.0, round: false },
    KeyDef { label: "\\",  zone: 46, x: 13.5, y: 3.75, width: 1.5, round: false },
    KeyDef { label: "DEL", zone: 73, x: 15.5, y: 3.75, width: 1.0, round: false },
    KeyDef { label: "END", zone: 74, x: 16.5, y: 3.75, width: 1.0, round: false },
    KeyDef { label: "PG▼", zone: 75, x: 17.5, y: 3.75, width: 1.0, round: false },

    // Row 3: ASDF row (13 keys)
    KeyDef { label: "CAPS",  zone: 54, x: 0.0,   y: 4.75, width: 1.75, round: false },
    KeyDef { label: "A",     zone: 1,  x: 1.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "S",     zone: 19, x: 2.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "D",     zone: 4,  x: 3.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "F",     zone: 6,  x: 4.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "G",     zone: 7,  x: 5.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "H",     zone: 8,  x: 6.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "J",     zone: 10, x: 7.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "K",     zone: 11, x: 8.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "L",     zone: 12, x: 9.75,  y: 4.75, width: 1.0,  round: false },
    KeyDef { label: ";",     zone: 48, x: 10.75, y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "'",     zone: 49, x: 11.75, y: 4.75, width: 1.0,  round: false },
    KeyDef { label: "Enter", zone: 37, x: 12.75, y: 4.75, width: 2.25, round: false },

    // Row 4: ZXCV row (13 keys)
    KeyDef { label: "SHIFT", zone: 105, x: 0.0,   y: 5.75, width: 2.25, round: false },
    KeyDef { label: "Z",     zone: 26,  x: 2.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "X",     zone: 24,  x: 3.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "C",     zone: 3,   x: 4.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "V",     zone: 22,  x: 5.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "B",     zone: 2,   x: 6.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "N",     zone: 14,  x: 7.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "M",     zone: 13,  x: 8.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: ",",     zone: 51,  x: 9.25,  y: 5.75, width: 1.0,  round: false },
    KeyDef { label: ".",     zone: 52,  x: 10.25, y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "/",     zone: 53,  x: 11.25, y: 5.75, width: 1.0,  round: false },
    KeyDef { label: "SHIFT", zone: 109, x: 12.25, y: 5.75, width: 2.75, round: false },
    KeyDef { label: "↑",     zone: 79,  x: 16.5,  y: 5.75, width: 1.0,  round: false },

    // Row 5: Bottom row (11 keys)
    KeyDef { label: "CTRL",  zone: 104, x: 0.0,   y: 6.75, width: 1.25, round: false },
    KeyDef { label: "Win",   zone: 107, x: 1.25,  y: 6.75, width: 1.25, round: false },
    KeyDef { label: "ALT",   zone: 106, x: 2.50,  y: 6.75, width: 1.25, round: false },
    KeyDef { label: "Space", zone: 41,  x: 3.75,  y: 6.75, width: 6.25, round: false },
    KeyDef { label: "ALT",   zone: 110, x: 10.0,  y: 6.75, width: 1.25, round: false },
    KeyDef { label: "FN",    zone: 111, x: 11.25, y: 6.75, width: 1.25, round: false },
    KeyDef { label: "Menu",  zone: 98,  x: 12.50, y: 6.75, width: 1.25, round: false },
    KeyDef { label: "CTRL",  zone: 108, x: 13.75, y: 6.75, width: 1.25, round: false },
    KeyDef { label: "←",     zone: 77,  x: 15.5,  y: 6.75, width: 1.0,  round: false },
    KeyDef { label: "↓",     zone: 78,  x: 16.5,  y: 6.75, width: 1.0,  round: false },
    KeyDef { label: "→",     zone: 76,  x: 17.5,  y: 6.75, width: 1.0,  round: false },
];

const REPORT_LONG: u8 = 0x11;
const DEVICE_INDEX: u8 = 0xff;
const SW_ID: u8 = 0x0a;

const FEAT_FIRMWARE_INFO: u16 = 0x0003;
const FEAT_DEVICE_NAME: u16 = 0x0005;
const FEAT_KEYBOARD_LAYOUT2: u16 = 0x4540;
const FEAT_BRIGHTNESS: u16 = 0x8040;
const FEAT_RGB_EFFECTS: u16 = 0x8071;
const FEAT_PER_KEY2: u16 = 0x8081;
const FEAT_PROFILE_MGMT: u16 = 0x8101;

const HIDPP_ERR_BUSY: u8 = 0x08;
const FRAME_END_BACKOFF_MS: [u64; 4] = [20, 40, 60, 90];

/// Read-only runtime lighting state queried directly from the keyboard hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HardwareState {
    /// True when 0x8071 sw_control cluster bit (0x01) is active (host software owns RGB).
    pub sw_controlled: bool,
    /// Raw 0x8071 sw_control flags byte (0x00 = onboard firmware control).
    pub sw_control_flags: u8,
    /// Current 0x8040 hardware brightness percentage (0..=100), if supported.
    pub hardware_brightness: Option<u8>,
}

/// Feature indices cached after initial read-only discovery so periodic status polls
/// need only 1-2 HID++ exchanges instead of re-enumerating all features and clusters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachedIndices {
    pub rgb_effects_idx: u8,
    pub brightness_idx: Option<u8>,
    pub brightness_max: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureRef {
    pub index: u8,
    pub flags: u8,
    pub version: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterEffectInfo {
    pub index: u8,
    pub effect_id: u16,
    pub capabilities: u16,
    pub period_ms: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterInfo {
    pub index: u8,
    pub location: u16,
    pub effects: Vec<ClusterEffectInfo>,
    pub persistency_caps: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeInfo {
    pub protocol_major: u8,
    pub protocol_minor: u8,
    pub name: String,
    pub device_type: u8,
    pub firmware: Vec<String>,
    pub layout_id: Option<u8>,
    pub rgb_effects: FeatureRef,
    pub per_key: FeatureRef,
    pub profile_mgmt: Option<FeatureRef>,
    pub brightness_feat: Option<FeatureRef>,
    pub brightness_max: Option<u16>,
    pub hardware_brightness: Option<u8>,
    pub nv_caps: u16,
    pub ext_caps: u16,
    pub multicluster_effects: u8,
    pub clusters: Vec<ClusterInfo>,
    pub sw_control: (u8, u8),
    pub profile_mode: Option<(u8, u16)>,
    pub raw_zone_pages: [[u8; 14]; 3],
    pub zones: Vec<u8>,
}

fn hidpp_error_name(code: u8) -> &'static str {
    match code {
        0x01 => "UNKNOWN",
        0x02 => "INVALID_ARGUMENT",
        0x03 => "OUT_OF_RANGE",
        0x04 => "HW_ERROR",
        0x05 => "NOT_ALLOWED",
        0x06 => "INVALID_FEATURE_INDEX",
        0x07 => "INVALID_FUNCTION_ID",
        0x08 => "BUSY",
        0x09 => "UNSUPPORTED",
        _ => "OTHER",
    }
}

#[derive(Debug)]
enum HidppError {
    Io(io::Error),
    Device { feature: u8, function: u8, code: u8 },
}

impl From<io::Error> for HidppError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<HidppError> for io::Error {
    fn from(value: HidppError) -> Self {
        match value {
            HidppError::Io(e) => e,
            HidppError::Device {
                feature,
                function,
                code,
            } => io::Error::other(format!(
                "HID++ 错误 (feat=0x{feature:02X}, fn={function}, code=0x{code:02X} {})",
                hidpp_error_name(code)
            )),
        }
    }
}

fn scale_brightness(raw: u16, max: Option<u16>) -> u8 {
    match max {
        Some(m) if m > 0 && m != 100 => {
            (((u32::from(raw.min(m)) * 100) + (u32::from(m) / 2)) / u32::from(m)).min(100) as u8
        }
        _ => raw.min(100) as u8,
    }
}

fn retry_on_busy<T, F, S>(mut op: F, mut sleep: S) -> Result<T, HidppError>
where
    F: FnMut() -> Result<T, HidppError>,
    S: FnMut(u64),
{
    for &delay_ms in &FRAME_END_BACKOFF_MS {
        match op() {
            Ok(v) => return Ok(v),
            Err(HidppError::Device {
                code: HIDPP_ERR_BUSY,
                ..
            }) => sleep(delay_ms),
            Err(e) => return Err(e),
        }
    }
    op()
}

fn build_long_request(feature_index: u8, function: u8, params: &[u8]) -> [u8; 20] {
    let mut p = [0u8; 20];
    p[0] = REPORT_LONG;
    p[1] = DEVICE_INDEX;
    p[2] = feature_index;
    p[3] = ((function & 0x0f) << 4) | (SW_ID & 0x0f);
    let n = params.len().min(16);
    p[4..4 + n].copy_from_slice(&params[..n]);
    p
}

fn matches_long_report(desc: &[u8]) -> bool {
    let mut items = desc.iter().copied();
    let (mut id, mut width, mut count) = (0, 0, 0);
    let (mut input, mut output) = (false, false);
    while let Some(tag) = items.next() {
        let len = match tag & 3 {
            3 => 4,
            n => n as usize,
        };
        let mut value = [0u8; 4];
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
                if (id, width, count) == (u32::from(REPORT_LONG), 8, 19) && value & 1 == 0 {
                    if tag & 0xfc == 0x80 {
                        input = true;
                    } else {
                        output = true;
                    }
                }
            }
            0xfc => return false,
            _ => {}
        }
    }
    input && output
}

/// Decode 3 pages of 0x8081 getInfo(0x00, page) 14-byte bitmaps into zone IDs (1..=254).
pub fn decode_zone_bitmap(pages: &[[u8; 14]; 3]) -> Vec<u8> {
    let mut zones = Vec::new();
    for (page_idx, bitmap) in pages.iter().enumerate() {
        let base = page_idx * 112;
        for (byte_idx, &byte) in bitmap.iter().enumerate() {
            for bit in 0..8 {
                if (byte >> bit) & 1 != 0 {
                    let zone = base + byte_idx * 8 + bit;
                    if (1..=254).contains(&zone) {
                        zones.push(zone as u8);
                    }
                }
            }
        }
    }
    zones
}

fn pack_per_key_packets(entries: &[(u8, u32)]) -> Vec<(u8, [u8; 16])> {
    // Group identical colors first to leverage fn 6 (up to 13 zones per packet).
    let mut by_color: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for &(zone, rgb) in entries {
        if zone == 0 || zone == 0xff {
            continue;
        }
        by_color.entry(rgb & 0x00ff_ffff).or_default().push(zone);
    }

    let mut packets = Vec::new();
    let mut singles: Vec<(u8, u32)> = Vec::new();
    for (rgb, zones) in by_color {
        if zones.len() >= 4 {
            let [_, r, g, b] = rgb.to_be_bytes();
            for chunk in zones.chunks(13) {
                let mut params = [0u8; 16];
                params[0..3].copy_from_slice(&[r, g, b]);
                params[3..3 + chunk.len()].copy_from_slice(chunk);
                packets.push((6, params));
            }
        } else {
            for z in zones {
                singles.push((z, rgb));
            }
        }
    }

    singles.sort_by_key(|&(z, _)| z);
    let mut i = 0;
    let mut remainder: Vec<(u8, u32)> = Vec::new();
    while i < singles.len() {
        // Use fn 2 (5 consecutive zones) whenever 5 sorted zones are contiguous.
        if i + 5 <= singles.len()
            && singles[i].0 <= 250
            && singles[i + 1].0 == singles[i].0 + 1
            && singles[i + 2].0 == singles[i].0 + 2
            && singles[i + 3].0 == singles[i].0 + 3
            && singles[i + 4].0 == singles[i].0 + 4
        {
            let mut params = [0u8; 16];
            params[0] = singles[i].0;
            for k in 0..5 {
                let [_, r, g, b] = singles[i + k].1.to_be_bytes();
                params[1 + k * 3..4 + k * 3].copy_from_slice(&[r, g, b]);
            }
            packets.push((2, params));
            i += 5;
        } else {
            remainder.push(singles[i]);
            i += 1;
        }
    }

    for chunk in remainder.chunks(4) {
        let mut params = [0u8; 16];
        for (idx, &(zone, rgb)) in chunk.iter().enumerate() {
            let [_, r, g, b] = rgb.to_be_bytes();
            let off = idx * 4;
            params[off..off + 4].copy_from_slice(&[zone, r, g, b]);
        }
        packets.push((1, params));
    }

    packets
}

pub struct LogitechProXRapid {
    dev: HidDevice,
    rgb_effects_idx: u8,
    per_key_idx: u8,
    profile_mgmt_idx: Option<u8>,
    brightness_idx: Option<u8>,
    brightness_max: Option<u16>,
    clusters: Vec<ClusterInfo>,
    zones: Vec<u8>,
    claimed: bool,
    last_frame: Option<[u32; PRO_X_RAPID_KEYS]>,
    _lease: Lease,
}

impl LogitechProXRapid {
    /// Fast read-only HID enumeration check without opening the device.
    pub fn connected() -> bool {
        HidApi::new().is_ok_and(|api| {
            api.device_list().any(|d| {
                (d.vendor_id(), d.product_id(), d.usage_page(), d.usage())
                    == (VENDOR_ID, PRODUCT_ID, USAGE_PAGE, LONG_USAGE)
            })
        })
    }

    fn from_raw(dev: HidDevice, lease: Lease) -> Self {
        Self {
            dev,
            rgb_effects_idx: 0,
            per_key_idx: 0,
            profile_mgmt_idx: None,
            brightness_idx: None,
            brightness_max: None,
            clusters: Vec::new(),
            zones: Vec::new(),
            claimed: false,
            last_frame: None,
            _lease: lease,
        }
    }

    fn apply_probe_info(&mut self, info: ProbeInfo) -> io::Result<HardwareState> {
        if !info.name.contains("PRO X")
            || PRO_X_RAPID_LAYOUT
                .iter()
                .any(|k| !info.zones.contains(&k.zone))
        {
            return Err(io::Error::other(
                "键盘灯区位图或型号与 PRO X TKL RAPID 不符，未写入",
            ));
        }
        let state = HardwareState {
            sw_controlled: (info.sw_control.0 & 0x01) != 0,
            sw_control_flags: info.sw_control.0,
            hardware_brightness: info.hardware_brightness,
        };
        self.rgb_effects_idx = info.rgb_effects.index;
        self.per_key_idx = info.per_key.index;
        self.profile_mgmt_idx = info.profile_mgmt.map(|f| f.index);
        self.brightness_idx = info.brightness_feat.map(|f| f.index);
        self.brightness_max = info.brightness_max;
        self.clusters = info.clusters;
        self.zones = info.zones;
        Ok(state)
    }

    /// Open and perform read-only HID++ discovery only. Never changes lighting or mode.
    pub fn open() -> io::Result<Self> {
        let lease = Lease::take(windows_sys::w!("Local\\MyDeviceCenter-Logitech-C35B"))?;
        let dev = open_hid_device()?;
        let mut kb = Self::from_raw(dev, lease);
        let info = kb.probe_inner()?;
        kb.apply_probe_info(info)?;
        Ok(kb)
    }

    /// Cached feature indices discovered on this handle.
    pub fn cached_indices(&self) -> CachedIndices {
        CachedIndices {
            rgb_effects_idx: self.rgb_effects_idx,
            brightness_idx: self.brightness_idx,
            brightness_max: self.brightness_max,
        }
    }

    /// Lightweight read-only poll for background watchers.
    /// Uses cached feature indices (only 1-2 HID++ exchanges) when available,
    /// falling back to full validated discovery on first connect or after disconnect/error.
    pub fn poll_hardware_state(cached: &mut Option<CachedIndices>) -> io::Result<HardwareState> {
        let lease = Lease::take(windows_sys::w!("Local\\MyDeviceCenter-Logitech-C35B"))?;
        let dev = match open_hid_device() {
            Ok(dev) => dev,
            Err(e) => {
                *cached = None;
                return Err(e);
            }
        };
        let mut kb = Self::from_raw(dev, lease);
        if let Some(idx) = *cached {
            kb.rgb_effects_idx = idx.rgb_effects_idx;
            kb.brightness_idx = idx.brightness_idx;
            kb.brightness_max = idx.brightness_max;
            match kb.hardware_state_raw() {
                Ok(state) => return Ok(state),
                Err(HidppError::Device { code: 0x06, .. }) => {
                    // Feature table shifted (e.g. firmware update): rediscover below.
                    *cached = None;
                }
                Err(e) => {
                    *cached = None;
                    return Err(e.into());
                }
            }
        }
        let info = kb.probe_inner()?;
        let state = kb.apply_probe_info(info)?;
        *cached = Some(kb.cached_indices());
        Ok(state)
    }

    /// Run a complete read-only probe of the connected keyboard.
    pub fn probe() -> io::Result<ProbeInfo> {
        let lease = Lease::take(windows_sys::w!("Local\\MyDeviceCenter-Logitech-C35B"))?;
        let dev = open_hid_device()?;
        let kb = Self::from_raw(dev, lease);
        kb.probe_inner()
    }

    fn hardware_state_raw(&self) -> Result<HardwareState, HidppError> {
        let sw = self.exchange_raw(self.rgb_effects_idx, 5, &[0x00, 0x00, 0x00])?;
        let sw_control_flags = sw[1];
        let hardware_brightness = self.brightness_idx.and_then(|idx| {
            self.exchange_raw(idx, 1, &[]).ok().map(|rep| {
                let raw = u16::from_be_bytes([rep[0], rep[1]]);
                scale_brightness(raw, self.brightness_max)
            })
        });
        Ok(HardwareState {
            sw_controlled: (sw_control_flags & 0x01) != 0,
            sw_control_flags,
            hardware_brightness,
        })
    }

    /// Strictly read-only query of 0x8071 software control state and 0x8040 hardware brightness.
    pub fn hardware_state(&self) -> io::Result<HardwareState> {
        self.hardware_state_raw().map_err(io::Error::from)
    }

    pub fn zones(&self) -> &[u8] {
        &self.zones
    }

    fn exchange_raw(
        &self,
        feature_index: u8,
        function: u8,
        params: &[u8],
    ) -> Result<[u8; 16], HidppError> {
        let req = build_long_request(feature_index, function, params);
        send(&self.dev, &req)?;
        let expected_fn_sw = req[3];
        let deadline = Instant::now() + Duration::from_millis(650);
        let mut reply = [0u8; 20];
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            if remain.is_zero() {
                return Err(HidppError::Io(io::Error::other(format!(
                    "HID++ 回复超时 (feat=0x{feature_index:02X}, fn={function})"
                ))));
            }
            let timeout_ms = remain.as_millis().clamp(1, 650) as i32;
            let n = self
                .dev
                .read_timeout(&mut reply, timeout_ms)
                .map_err(|e| HidppError::Io(io::Error::other(e)))?;
            if n == 0 {
                continue;
            }
            if n != 20 || reply[0] != REPORT_LONG || reply[1] != DEVICE_INDEX {
                continue;
            }
            // Error reply: 11 FF FF <featIdx> <fn<<4|swid> <errCode>
            if reply[2] == 0xff && reply[3] == feature_index && reply[4] == expected_fn_sw {
                return Err(HidppError::Device {
                    feature: feature_index,
                    function,
                    code: reply[5],
                });
            }
            // Normal reply matching our feature index, function and software ID.
            // Unsolicited device notifications carry swid == 0 and are ignored.
            if reply[2] == feature_index && reply[3] == expected_fn_sw {
                let mut data = [0u8; 16];
                data.copy_from_slice(&reply[4..20]);
                return Ok(data);
            }
        }
    }

    fn exchange(&self, feature_index: u8, function: u8, params: &[u8]) -> io::Result<[u8; 16]> {
        self.exchange_raw(feature_index, function, params)
            .map_err(io::Error::from)
    }

    fn lookup_feature(&self, feature_id: u16) -> io::Result<Option<FeatureRef>> {
        let [hi, lo] = feature_id.to_be_bytes();
        let rep = self.exchange(0, 0, &[hi, lo])?;
        if rep[0] == 0 {
            return Ok(None);
        }
        Ok(Some(FeatureRef {
            index: rep[0],
            flags: rep[1],
            version: rep[2],
        }))
    }

    fn probe_inner(&self) -> io::Result<ProbeInfo> {
        let ping = self.exchange(0, 1, &[0, 0, 0x5a])?;
        if ping[2] != 0x5a {
            return Err(io::Error::other("HID++ Ping 回显不匹配"));
        }
        let protocol_major = ping[0];
        let protocol_minor = ping[1];

        let rgb_effects = self
            .lookup_feature(FEAT_RGB_EFFECTS)?
            .ok_or_else(|| io::Error::other("设备未报告 0x8071 RGBEffects 特性"))?;
        let per_key = self
            .lookup_feature(FEAT_PER_KEY2)?
            .ok_or_else(|| io::Error::other("设备未报告 0x8081 PerKeyLighting2 特性"))?;
        let profile_mgmt = self.lookup_feature(FEAT_PROFILE_MGMT)?;

        let (name, device_type) = if let Some(f) = self.lookup_feature(FEAT_DEVICE_NAME)? {
            let len = self.exchange(f.index, 0, &[])?[0] as usize;
            let mut bytes = Vec::with_capacity(len);
            let mut offset = 0usize;
            while offset < len {
                let chunk = self.exchange(f.index, 1, &[offset as u8])?;
                let take = (len - offset).min(16);
                bytes.extend_from_slice(&chunk[..take]);
                offset += take;
            }
            let dtype = self.exchange(f.index, 2, &[])?[0];
            (String::from_utf8_lossy(&bytes).into_owned(), dtype)
        } else {
            (String::new(), 0)
        };

        let mut firmware = Vec::new();
        if let Some(f) = self.lookup_feature(FEAT_FIRMWARE_INFO)? {
            let count = self.exchange(f.index, 0, &[])?[0];
            for e in 0..count {
                let rep = self.exchange(f.index, 1, &[e])?;
                let etype = rep[0] & 0x0f;
                if matches!(etype, 0 | 1) {
                    let prefix = String::from_utf8_lossy(&rep[1..4])
                        .trim_end_matches('\0')
                        .to_owned();
                    firmware.push(format!(
                        "{prefix} {:02X}.{:02X}.B{:02X}{:02X}",
                        rep[4], rep[5], rep[6], rep[7]
                    ));
                }
            }
        }

        let layout_id = if let Some(f) = self.lookup_feature(FEAT_KEYBOARD_LAYOUT2)? {
            Some(self.exchange(f.index, 0, &[])?[0])
        } else {
            None
        };

        let brightness_feat = self.lookup_feature(FEAT_BRIGHTNESS)?;
        let (brightness_max, hardware_brightness) = if let Some(f) = brightness_feat {
            let max = self
                .exchange(f.index, 0, &[])
                .ok()
                .map(|rep| u16::from_be_bytes([rep[0], rep[1]]));
            let cur = self
                .exchange(f.index, 1, &[])
                .ok()
                .map(|r| scale_brightness(u16::from_be_bytes([r[0], r[1]]), max));
            (max, cur)
        } else {
            (None, None)
        };

        // 0x8071 getInfo(0xFF, 0xFF, 0x00) -> device info
        let dev_info = self.exchange(rgb_effects.index, 0, &[0xff, 0xff, 0x00])?;
        let cluster_count = dev_info[2];
        let nv_caps = u16::from_be_bytes([dev_info[3], dev_info[4]]);
        let ext_caps = u16::from_be_bytes([dev_info[5], dev_info[6]]);
        let multicluster_effects = dev_info[7];

        let mut clusters = Vec::with_capacity(usize::from(cluster_count));
        for c in 0..cluster_count {
            let ci = self.exchange(rgb_effects.index, 0, &[c, 0xff, 0x00])?;
            let location = u16::from_be_bytes([ci[2], ci[3]]);
            let effect_count = ci[4];
            let persistency_caps = ci[6];
            let mut effects = Vec::with_capacity(usize::from(effect_count));
            for e in 0..effect_count {
                let ei = self.exchange(rgb_effects.index, 0, &[c, e, 0x00])?;
                effects.push(ClusterEffectInfo {
                    index: e,
                    effect_id: u16::from_be_bytes([ei[2], ei[3]]),
                    capabilities: u16::from_be_bytes([ei[4], ei[5]]),
                    period_ms: u16::from_be_bytes([ei[6], ei[7]]),
                });
            }
            clusters.push(ClusterInfo {
                index: c,
                location,
                effects,
                persistency_caps,
            });
        }

        // 0x8071 fn 5 GET: [0x00, 0x00, 0x00]
        let sw = self.exchange(rgb_effects.index, 5, &[0x00, 0x00, 0x00])?;
        let sw_control = (sw[1], sw[2]);

        // 0x8101 fn 6 GET: [0x00]
        let profile_mode = if let Some(pm) = profile_mgmt {
            let pm_rep = self.exchange(pm.index, 6, &[0x00])?;
            Some((pm_rep[0], u16::from_be_bytes([pm_rep[1], pm_rep[2]])))
        } else {
            None
        };

        // 0x8081 fn 0 getInfo(0x00, page) for pages 0..=2
        let mut raw_zone_pages = [[0u8; 14]; 3];
        for page in 0..3u8 {
            let zp = self.exchange(per_key.index, 0, &[0x00, page])?;
            raw_zone_pages[usize::from(page)].copy_from_slice(&zp[2..16]);
        }
        let zones = decode_zone_bitmap(&raw_zone_pages);

        Ok(ProbeInfo {
            protocol_major,
            protocol_minor,
            name,
            device_type,
            firmware,
            layout_id,
            rgb_effects,
            per_key,
            profile_mgmt,
            brightness_feat,
            brightness_max,
            hardware_brightness,
            nv_caps,
            ext_caps,
            multicluster_effects,
            clusters,
            sw_control,
            profile_mode,
            raw_zone_pages,
            zones,
        })
    }

    /// Claim volatile RAM software lighting control. Never writes to Flash/EEPROM
    /// and never modifies 0x8101 onboard/analog profiles unless `use_host_mode` is true.
    pub fn claim(&mut self, use_host_mode: bool) -> io::Result<()> {
        if use_host_mode && let Some(pm_idx) = self.profile_mgmt_idx {
            // 0x8101 fn 6 [0x05]: temporary runtime host mode (resets on power cycle).
            self.exchange(pm_idx, 6, &[0x05])?;
        }
        // 0x8071 fn 5: set SW control for clusters + power modes, no unsolicited events.
        self.exchange(self.rgb_effects_idx, 5, &[0x01, 0x03, 0x00])?;
        // Set each cluster to Fixed (effectId == 0x0001) in RAM only (byte 12 = 0x01)
        // so that 0x8081 per-key layer is visible.
        for cluster in &self.clusters {
            let Some(fixed) = cluster.effects.iter().find(|e| e.effect_id == 0x0001) else {
                continue;
            };
            let mut params = [0u8; 16];
            params[0] = cluster.index;
            params[1] = fixed.index;
            params[5] = 0x02; // Fixed: no ramp animation
            params[12] = 0x01; // RAM only (bit 0 = volatile, bit 1 = 0 NO EEPROM)
            self.exchange(self.rgb_effects_idx, 1, &params)?;
        }
        self.claimed = true;
        self.last_frame = None;
        Ok(())
    }

    fn ensure_claimed(&mut self) -> io::Result<()> {
        if !self.claimed {
            self.claim(false)?;
        }
        Ok(())
    }

    /// Release software control and return the keyboard to its onboard profile.
    pub fn release(&mut self, restore_profile_mode: bool) -> io::Result<()> {
        self.exchange(self.rgb_effects_idx, 5, &[0x01, 0x00, 0x00])?;
        if restore_profile_mode && let Some(pm_idx) = self.profile_mgmt_idx {
            self.exchange(pm_idx, 6, &[0x03])?;
        }
        self.claimed = false;
        self.last_frame = None;
        Ok(())
    }

    /// Paint all 92 PRO X TKL RAPID LEDs in `PRO_X_RAPID_LAYOUT` order (RAM only).
    pub fn show_keys(&mut self, colors: &[u32; PRO_X_RAPID_KEYS]) -> io::Result<usize> {
        self.ensure_claimed()?;
        if self.last_frame == Some(*colors) {
            return Ok(0);
        }
        let entries: Vec<(u8, u32)> = PRO_X_RAPID_LAYOUT
            .iter()
            .zip(colors)
            .map(|(k, &rgb)| (k.zone, rgb))
            .collect();
        let sent = self.show_zones(&entries)?;
        self.last_frame = Some(*colors);
        Ok(sent)
    }

    /// Paint all 92 PRO X TKL RAPID LEDs with one solid color (RAM only).
    pub fn show(&mut self, rgb: u32) -> io::Result<()> {
        self.show_keys(&[rgb; PRO_X_RAPID_KEYS]).map(|_| ())
    }

    /// Stage and atomically commit a per-key frame to volatile RAM only.
    /// Returns the number of HID++ packets sent (including frameEnd).
    pub fn show_zones(&mut self, entries: &[(u8, u32)]) -> io::Result<usize> {
        self.last_frame = None;
        let packets = pack_per_key_packets(entries);
        let mut sent = 0usize;
        for (func, params) in &packets {
            self.send_per_key_with_retry(*func, params)?;
            sent += 1;
        }
        // 0x8081 fn 7 frameEnd: persistence = 0 (RAM only), currentFrame = 0, next = 0.
        self.send_per_key_with_retry(7, &[0u8; 16])?;
        sent += 1;
        Ok(sent)
    }

    /// Paint every present zone with one solid color in volatile RAM.
    pub fn show_solid(&mut self, rgb: u32) -> io::Result<usize> {
        let entries: Vec<(u8, u32)> = self.zones.iter().map(|&z| (z, rgb)).collect();
        self.show_zones(&entries)
    }

    /// Diagnostic: set every cluster to 0x8071 Fixed effect directly (RAM only).
    pub fn show_cluster_fixed(&mut self, rgb: u32) -> io::Result<()> {
        self.last_frame = None;
        let [_, r, g, b] = rgb.to_be_bytes();
        for cluster in &self.clusters {
            let Some(fixed) = cluster.effects.iter().find(|e| e.effect_id == 0x0001) else {
                continue;
            };
            let mut params = [0u8; 16];
            params[0] = cluster.index;
            params[1] = fixed.index;
            params[2] = r;
            params[3] = g;
            params[4] = b;
            params[5] = 0x02;
            params[12] = 0x01; // RAM only
            self.exchange(self.rgb_effects_idx, 1, &params)?;
        }
        Ok(())
    }

    fn send_per_key_with_retry(&self, function: u8, params: &[u8]) -> io::Result<()> {
        retry_on_busy(
            || self.exchange_raw(self.per_key_idx, function, params),
            |delay_ms| thread::sleep(Duration::from_millis(delay_ms)),
        )
        .map(|_| ())
        .map_err(io::Error::from)
    }
}

fn open_hid_device() -> io::Result<HidDevice> {
    let api = HidApi::new().map_err(io::Error::other)?;
    let mut found = None;
    for info in api.device_list().filter(|d| {
        (d.vendor_id(), d.product_id(), d.usage_page(), d.usage())
            == (VENDOR_ID, PRODUCT_ID, USAGE_PAGE, LONG_USAGE)
    }) {
        let dev = info.open_device(&api).map_err(io::Error::other)?;
        let mut desc = [0u8; 4096];
        let n = dev
            .get_report_descriptor(&mut desc)
            .map_err(io::Error::other)?;
        if !matches_long_report(&desc[..n]) {
            continue;
        }
        if found.replace(dev).is_some() {
            return Err(io::Error::other(
                "发现多个罗技 PRO X TKL RAPID 灯控接口，请只连接一把目标键盘",
            ));
        }
    }
    found.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "未找到罗技 PRO X TKL RAPID 的 HID++ 长报告接口",
        )
    })
}

/// Read-only check for Logitech G HUB updater service state.
pub fn ghub_service_active() -> io::Result<bool> {
    super::service_active(windows_sys::w!("LGHUBUpdaterService"))
}

/// Read-only check for Logitech LampArray Service (`logi_lamparray_service`), which bridges
/// supported Logitech keyboards into Windows Dynamic Lighting.
pub fn lamparray_service_active() -> io::Result<bool> {
    super::service_active(windows_sys::w!("logi_lamparray_service"))
}

fn is_logitech_lamparray_device_key(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.contains("HID_DEVICE_SYSTEM_VHF")
        || (upper.contains("VID_046D") && upper.contains("PID_C35B"))
}

fn dynamic_lighting_targets_logitech(
    global_enabled: Option<u32>,
    devices: &[(String, Option<u32>)],
) -> bool {
    if global_enabled.unwrap_or(0) == 0 {
        return false;
    }
    let mut matched_any = false;
    for (name, enabled) in devices {
        if is_logitech_lamparray_device_key(name) {
            matched_any = true;
            if enabled.unwrap_or(1) != 0 {
                return true;
            }
        }
    }
    !matched_any
}

struct RegKey(windows_sys::Win32::System::Registry::HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: self.0 is an open registry key handle owned by this wrapper.
        unsafe {
            windows_sys::Win32::System::Registry::RegCloseKey(self.0);
        }
    }
}

fn open_reg_key(
    parent: windows_sys::Win32::System::Registry::HKEY,
    subkey: *const u16,
) -> io::Result<Option<RegKey>> {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY, KEY_READ, RegOpenKeyExW},
    };
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: parent is a valid open/predefined HKEY, subkey is NUL-terminated UTF-16,
    // and hkey receives the opened handle on ERROR_SUCCESS.
    let status = unsafe { RegOpenKeyExW(parent, subkey, 0, KEY_READ, &mut hkey) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(Some(RegKey(hkey)))
}

fn read_reg_dword(
    key: windows_sys::Win32::System::Registry::HKEY,
    name: *const u16,
) -> io::Result<Option<u32>> {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{REG_DWORD, RegQueryValueExW},
    };
    let mut ty = 0u32;
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: key is a valid open HKEY, name is NUL-terminated UTF-16, and data/size match u32.
    let status = unsafe {
        RegQueryValueExW(
            key,
            name,
            std::ptr::null(),
            &mut ty,
            (&mut data as *mut u32).cast::<u8>(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if ty != REG_DWORD || size != std::mem::size_of::<u32>() as u32 {
        return Ok(None);
    }
    Ok(Some(data))
}

/// Strictly read-only check of whether Windows Dynamic Lighting (`HKCU\Software\Microsoft\Lighting`)
/// is currently enabled for Logitech LampArray devices in this user session.
pub fn windows_dynamic_lighting_active() -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, RegEnumKeyExW},
    };
    let Some(root) = open_reg_key(
        HKEY_CURRENT_USER,
        windows_sys::w!(r"Software\Microsoft\Lighting"),
    )?
    else {
        return Ok(false);
    };
    let global_enabled = read_reg_dword(root.0, windows_sys::w!("AmbientLightingEnabled"))?;
    if global_enabled.unwrap_or(0) == 0 {
        return Ok(false);
    }
    let mut devices = Vec::new();
    if let Some(devices_key) = open_reg_key(root.0, windows_sys::w!("Devices"))? {
        let mut index = 0u32;
        loop {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            // SAFETY: devices_key.0 is an open HKEY; buf/len provide writable UTF-16 storage.
            let status = unsafe {
                RegEnumKeyExW(
                    devices_key.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            index = index.saturating_add(1);
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status == ERROR_MORE_DATA {
                continue;
            }
            if status != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            if is_logitech_lamparray_device_key(&name)
                && let Some(child) = open_reg_key(devices_key.0, buf.as_ptr())?
            {
                let enabled = read_reg_dword(child.0, windows_sys::w!("AmbientLightingEnabled"))?;
                devices.push((name, enabled));
            }
        }
    }
    Ok(dynamic_lighting_targets_logitech(global_enabled, &devices))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_bitmap_decodes_pages_and_excludes_sentinels() {
        let mut pages = [[0u8; 14]; 3];
        // Page 0: bit 0 (0x00 sentinel -> ignored), bit 1 (zone 1), bit 38 (Esc)
        pages[0][0] = 0b0000_0011;
        pages[0][4] = 1 << 6; // 32 + 6 = 38
        // Page 1: zone 153 = 112 + 41 -> byte 5, bit 1
        pages[1][5] = 1 << 1;
        // Page 2: zone 254 = 224 + 30 -> byte 3, bit 6; zone 255 = bit 7 (ignored)
        pages[2][3] = 0b1100_0000;
        assert_eq!(decode_zone_bitmap(&pages), vec![1, 38, 153, 254]);
    }

    #[test]
    fn packet_packer_uses_single_value_consecutive_and_individual_commands() {
        // 5 identical colors -> fn 6 (1 packet)
        // 5 consecutive distinct colors -> fn 2 (1 packet)
        // 2 arbitrary distinct colors -> fn 1 (1 packet)
        let entries = vec![
            (10, 0x112233),
            (11, 0x112233),
            (12, 0x112233),
            (13, 0x112233),
            (14, 0x112233),
            (20, 0x010000),
            (21, 0x020000),
            (22, 0x030000),
            (23, 0x040000),
            (24, 0x050000),
            (50, 0xaa0000),
            (99, 0x00bb00),
            (0, 0xffffff),    // sentinel ignored
            (0xff, 0xffffff), // sentinel ignored
        ];
        let packets = pack_per_key_packets(&entries);
        assert_eq!(packets.len(), 3);
        assert_eq!(packets[0].0, 6);
        assert_eq!(&packets[0].1[..8], &[0x11, 0x22, 0x33, 10, 11, 12, 13, 14]);
        assert_eq!(packets[1].0, 2);
        assert_eq!(packets[1].1[0], 20);
        assert_eq!(&packets[1].1[1..4], &[0x01, 0x00, 0x00]);
        assert_eq!(&packets[1].1[13..16], &[0x05, 0x00, 0x00]);
        assert_eq!(packets[2].0, 1);
        assert_eq!(
            &packets[2].1[..8],
            &[50, 0xaa, 0x00, 0x00, 99, 0x00, 0xbb, 0x00]
        );
    }

    #[test]
    fn long_request_encodes_hidpp_header_and_sw_id() {
        let req = build_long_request(0x06, 5, &[0x01, 0x03, 0x00]);
        assert_eq!(&req[..7], &[0x11, 0xff, 0x06, 0x5a, 0x01, 0x03, 0x00]);
        assert!(req[7..].iter().all(|&b| b == 0));
    }

    #[test]
    fn report_descriptor_matches_only_hidpp_long_report() {
        let long_desc = [
            0x85, 0x11, 0x75, 8, 0x95, 19, 0x81, 0, 0x95, 19, 0x91, 0, 0xc0,
        ];
        let short_desc = [
            0x85, 0x10, 0x75, 8, 0x95, 6, 0x81, 0, 0x95, 6, 0x91, 0, 0xc0,
        ];
        assert!(matches_long_report(&long_desc));
        assert!(!matches_long_report(&short_desc));
    }

    #[test]
    fn pro_x_rapid_layout_has_92_unique_valid_zones_and_bounds() {
        let mut seen = std::collections::BTreeSet::new();
        for k in PRO_X_RAPID_LAYOUT {
            assert!((1..=254).contains(&k.zone), "invalid zone {}", k.zone);
            assert!(seen.insert(k.zone), "duplicate zone {}", k.zone);
            assert!(k.x >= 0.0 && k.x + k.width <= 18.51, "oob key {}", k.label);
            assert!((0.0..=1.0).contains(&k.x_norm()));
        }
        assert_eq!(seen.len(), PRO_X_RAPID_KEYS);
        assert_eq!(PRO_X_RAPID_LAYOUT.iter().filter(|k| k.round).count(), 5);
        // Verified special keys on 046D:C35B
        let find = |label: &str| {
            PRO_X_RAPID_LAYOUT
                .iter()
                .find(|k| k.label == label)
                .unwrap()
                .zone
        };
        assert_eq!(find("亮"), 150);
        assert_eq!(find("|<"), 155);
        assert_eq!(find(">||"), 152);
        assert_eq!(find(">|"), 154);
        assert_eq!(find("静"), 153);
        assert_eq!(find("\\"), 46);
        assert_eq!(find("FN"), 111);
        assert_eq!(find("Menu"), 98);
    }

    #[test]
    fn retry_on_busy_runs_all_four_backoffs_before_final_attempt() {
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();
        let res = retry_on_busy(
            || {
                attempts += 1;
                if attempts <= 4 {
                    Err(HidppError::Device {
                        feature: 0x07,
                        function: 7,
                        code: HIDPP_ERR_BUSY,
                    })
                } else {
                    Ok(42)
                }
            },
            |ms| sleeps.push(ms),
        );
        assert_eq!(res.unwrap(), 42);
        assert_eq!(attempts, 5);
        assert_eq!(sleeps, vec![20, 40, 60, 90]);
    }

    #[test]
    fn retry_on_busy_stops_immediately_on_non_busy_error() {
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();
        let res: Result<(), HidppError> = retry_on_busy(
            || {
                attempts += 1;
                Err(HidppError::Device {
                    feature: 0x07,
                    function: 7,
                    code: 0x05,
                })
            },
            |ms| sleeps.push(ms),
        );
        assert!(res.is_err());
        assert_eq!(attempts, 1);
        assert!(sleeps.is_empty());
    }

    #[test]
    fn scale_brightness_handles_percent_and_non_100_max() {
        assert_eq!(scale_brightness(50, Some(100)), 50);
        assert_eq!(scale_brightness(120, Some(100)), 100);
        assert_eq!(scale_brightness(128, Some(255)), 50);
        assert_eq!(scale_brightness(255, Some(255)), 100);
        assert_eq!(scale_brightness(0, Some(255)), 0);
        assert_eq!(scale_brightness(75, Some(0)), 75);
        assert_eq!(scale_brightness(75, None), 75);
    }

    #[test]
    fn dynamic_lighting_detection_respects_global_and_per_device_toggles() {
        let vhf =
            "HID#HID_DEVICE_SYSTEM_VHF#7&1d2f3a92&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
                .to_owned();
        let other = "HID#VID_1532&PID_0099#6&123456&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
            .to_owned();

        assert!(is_logitech_lamparray_device_key(&vhf));
        assert!(is_logitech_lamparray_device_key("hid#vid_046d&pid_c35b#0"));
        assert!(!is_logitech_lamparray_device_key(&other));

        // Global absent or off -> never active, even if a stale device subkey says 1.
        assert!(!dynamic_lighting_targets_logitech(None, &[]));
        assert!(!dynamic_lighting_targets_logitech(
            Some(0),
            &[(vhf.clone(), Some(1))]
        ));

        // Global on + matching VHF key enabled (or inheriting default) -> active.
        assert!(dynamic_lighting_targets_logitech(
            Some(1),
            &[(vhf.clone(), Some(1))]
        ));
        assert!(dynamic_lighting_targets_logitech(
            Some(1),
            &[(vhf.clone(), None)]
        ));

        // Global on, but user explicitly disabled the Logitech VHF device -> not active.
        assert!(!dynamic_lighting_targets_logitech(
            Some(1),
            &[(vhf.clone(), Some(0)), (other.clone(), Some(1))]
        ));

        // Global on, no matching device subkey yet -> Windows defaults newly attached LampArray to on.
        assert!(dynamic_lighting_targets_logitech(Some(1), &[]));
        assert!(dynamic_lighting_targets_logitech(
            Some(1),
            &[(other, Some(0))]
        ));
    }
}
