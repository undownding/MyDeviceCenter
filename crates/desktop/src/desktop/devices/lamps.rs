//! Windows dynamic lighting, in the interactive user's foreground session.
use super::{Identity, Layout, Led, MAX_DEVICES, MAX_LEDS, Plan};
use std::{
    io,
    time::{Duration, Instant},
};
use windows::{
    Devices::{
        Enumeration::DeviceInformation,
        Lights::{LampArray, LampArrayKind},
    },
    System::VirtualKey,
    UI::Color,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};

pub(super) struct Apartment(std::marker::PhantomData<*mut ()>);
impl Apartment {
    pub(super) fn enter() -> io::Result<Self> {
        // SAFETY: the worker owns this apartment and never transfers the guard.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        Ok(Self(std::marker::PhantomData))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances successful initialization on this worker.
        unsafe { RoUninitialize() }
    }
}

fn key_name(key: i32) -> Option<String> {
    let s = match key {
        48..=57 | 65..=90 => return Some((key as u8 as char).to_string()),
        96..=105 => return Some(format!("Num {}", key - 96)),
        112..=135 => return Some(format!("F{}", key - 111)),
        8 => "Back",
        9 => "Tab",
        13 => "Enter",
        20 => "Caps",
        27 => "Esc",
        32 => "Space",
        33 => "PgUp",
        34 => "PgDn",
        35 => "End",
        36 => "Home",
        37 => "←",
        38 => "↑",
        39 => "→",
        40 => "↓",
        44 => "PrtSc",
        45 => "Ins",
        46 => "Del",
        91 => "LWin",
        92 => "RWin",
        106 => "Num *",
        107 => "Num +",
        109 => "Num -",
        110 => "Num .",
        111 => "Num /",
        144 => "NumLock",
        145 => "Scroll",
        160 => "LShift",
        161 => "RShift",
        162 => "LCtrl",
        163 => "RCtrl",
        164 => "LAlt",
        165 => "RAlt",
        186 => ";",
        187 => "=",
        188 => ",",
        189 => "-",
        190 => ".",
        191 => "/",
        192 => "`",
        219 => "[",
        220 => "\\",
        221 => "]",
        222 => "'",
        _ => return None,
    };
    Some(s.into())
}

fn layout(array: &LampArray, id: String, name: String) -> io::Result<Layout> {
    let count = array.LampCount()? as usize;
    if !(1..=MAX_LEDS).contains(&count) {
        return Err(io::Error::other("灯珠数量超出支持范围"));
    }
    let category = match array.LampArrayKind()? {
        LampArrayKind::Keyboard => "键盘",
        LampArrayKind::Mouse => "鼠标",
        LampArrayKind::Chassis => "机箱",
        LampArrayKind::GameController => "手柄",
        LampArrayKind::Headset => "耳机",
        LampArrayKind::Speaker => "音箱",
        LampArrayKind::Microphone => "麦克风",
        _ => "灯光设备",
    };
    let mut leds: Vec<_> = (0..count).map(|i| Led::linear(i, count)).collect();
    let positions: Vec<_> = (0..count)
        .map(|i| {
            array
                .GetLampInfo(i as i32)
                .and_then(|info| info.Position())
                .map(|pos| (pos.X, pos.Y))
                .unwrap_or((f32::NAN, f32::NAN))
        })
        .collect();
    let min = positions.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let max = positions
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max);
    if max > min && (max - min).is_finite() && positions.iter().all(|p| p.0.is_finite()) {
        for (led, (x, y)) in leds.iter_mut().zip(positions) {
            led.position = (x - min) / (max - min);
            led.rainbow = led.position * (count - 1) as f32 / count as f32;
            if category == "键盘" && y.is_finite() {
                // LampArray coordinates are in meters. Quantize to a key pitch.
                led.cell = Some((
                    (y / 0.019).round() as usize,
                    ((x - min) / 0.019).round() as usize,
                ));
            }
        }
    }
    // Query the device's output mapping only. No keyboard input or hooks.
    if array.SupportsVirtualKeys().unwrap_or(false) {
        for key in 8..=222 {
            if let Some(name) = key_name(key)
                && let Ok(indices) = array.GetIndicesForKey(VirtualKey(key))
            {
                for &i in indices.as_slice() {
                    if let Some(led) = leds.get_mut(i as usize) {
                        led.name.clone_from(&name);
                    }
                }
            }
        }
    }
    Ok(Layout {
        id: Identity::Windows(id),
        name,
        category,
        leds,
        blocked: None,
    })
}

pub(super) fn scan() -> io::Result<Vec<Layout>> {
    let list =
        DeviceInformation::FindAllAsyncAqsFilter(&LampArray::GetDeviceSelector()?)?.join()?;
    let mut layouts = Vec::new();
    for i in 0..list.Size()?.min(MAX_DEVICES as u32) {
        let info = list.GetAt(i)?;
        let id = info.Id()?;
        let name = info.Name()?.to_string_lossy();
        match LampArray::FromIdAsync(&id)
            .and_then(|op| op.join())
            .map_err(io::Error::from)
            .and_then(|a| layout(&a, id.to_string_lossy(), name.clone()))
        {
            Ok(l) => layouts.push(l),
            Err(_) => layouts.push(Layout {
                id: Identity::Windows(id.to_string_lossy()),
                name,
                category: "设备",
                leds: Vec::new(),
                blocked: Some("无法读取灯区，请检查动态光效权限"),
            }),
        }
    }
    Ok(layouts)
}

pub(super) struct Output {
    array: LampArray,
    indices: Vec<i32>,
    interval: Duration,
    last: Option<Instant>,
}
impl Output {
    pub(super) fn open(p: &Plan) -> io::Result<Self> {
        let Identity::Windows(id) = &p.layout.id else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let array = LampArray::FromIdAsync(&HSTRING::from(id.as_str()))?.join()?;
        if layout(&array, id.clone(), p.layout.name.clone())? != p.layout {
            return Err(io::Error::other("Windows 灯区已变化，请重新检测"));
        }
        let indices = (0..array.LampCount()?).collect();
        let ticks = array.MinUpdateInterval()?.Duration.max(0) as u64;
        let interval = Duration::from_nanos(ticks.saturating_mul(100));
        Ok(Self {
            array,
            indices,
            interval,
            last: None,
        })
    }

    pub(super) fn show(&mut self, p: &Plan, elapsed: f32) -> io::Result<bool> {
        if !self.array.IsConnected()? {
            return Err(io::Error::other("设备已断开，请重新检测"));
        }
        // IsAvailable was added after the original Windows 10 API.
        let available = match self.array.IsAvailable() {
            Ok(value) => value,
            Err(e) if e.code() == windows::Win32::Foundation::E_NOINTERFACE => true,
            Err(e) => return Err(e.into()),
        };
        if !available || !self.array.IsEnabled()? {
            self.last = None;
            return Ok(false);
        }
        if self
            .last
            .is_some_and(|last| !p.animated() || last.elapsed() < self.interval)
        {
            return Ok(true);
        }
        let colors: Vec<_> = p
            .colors(elapsed)
            .map(|c| {
                let [_, r, g, b] = c.to_be_bytes();
                Color {
                    A: 255,
                    R: r,
                    G: g,
                    B: b,
                }
            })
            .collect();
        self.array.SetColorsForIndices(&colors, &self.indices)?;
        self.last = Some(Instant::now());
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "read-only query of physical LampArray devices in an interactive Windows session"]
    fn enumerate_windows_lighting() {
        let _apt = Apartment::enter().unwrap();
        let layouts = scan().unwrap();
        for layout in &layouts {
            println!(
                "{} · {} LEDs · {:?}",
                layout.category,
                layout.leds.len(),
                layout.blocked
            );
        }
        println!("{} LampArray devices", layouts.len());
    }
}
