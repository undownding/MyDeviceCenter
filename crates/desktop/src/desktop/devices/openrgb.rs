//! Local OpenRGB SDK. Negotiate v3 even with newer servers so the wire layout
//! is fixed. No rescan, resize, save, profile, or raw hardware commands.
use super::{Identity, Layout, Led, MAX_DEVICES, MAX_LEDS, Plan};
#[cfg(test)]
mod tests;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};

const VERSION: u32 = 3;
const MAX_PACKET: usize = 1024 * 1024;
const COUNT: u32 = 0;
const DESCRIBE: u32 = 1;
const PROTOCOL: u32 = 40;
const CLIENT_NAME: u32 = 50;
const UPDATE: u32 = 1050;
const CUSTOM: u32 = 1100;
const TYPES: &[&str] = &[
    "主板",
    "内存",
    "显卡",
    "散热器",
    "灯带",
    "键盘",
    "鼠标",
    "鼠标垫",
    "耳机",
    "耳机架",
    "手柄",
    "灯具",
    "音箱",
    "虚拟设备",
    "存储",
    "机箱",
    "麦克风",
    "配件",
    "小键盘",
    "笔记本",
    "显示器",
];

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "OpenRGB 响应格式异常，请重新检测",
    )
}

struct Block<'a>(&'a [u8]);
impl<'a> Block<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let (data, rest) = self.0.split_at_checked(n).ok_or_else(invalid)?;
        self.0 = rest;
        Ok(data)
    }
    fn short(&mut self) -> io::Result<usize> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize)
    }
    fn word(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> io::Result<String> {
        let n = self.short()?;
        if n > 4096 {
            return Err(invalid());
        }
        let raw = self.take(n)?.strip_suffix(&[0]).ok_or_else(invalid)?;
        if raw.contains(&0) {
            return Err(invalid());
        }
        Ok(String::from_utf8_lossy(raw).into_owned())
    }
}

fn describe(index: u32, bytes: &[u8]) -> io::Result<Layout> {
    let mut b = Block(bytes);
    if b.word()? as usize != bytes.len() {
        return Err(invalid());
    }
    let kind = b.word()?;
    let name = b.string()?;
    let vendor = b.string()?;
    let _description = b.string()?;
    let version = b.string()?;
    let serial = b.string()?;
    let location = b.string()?;
    let modes = b.short()?;
    let _active = b.word()?;
    // Mirror SetCustomMode's priority. Do not fall through to a different
    // mode if the first candidate auto-saves or uses a mode-specific palette.
    let mut candidate = None;
    for _ in 0..modes {
        let mode = b.string()?;
        let _value = b.word()?;
        let flags = b.word()?;
        b.take(9 * 4)?; // speed/brightness/color limits, speed, brightness, direction
        let color_type = b.word()?;
        let colors = b.short()?;
        b.take(4 * colors)?;
        if matches!(color_type, 1 | 2)
            && let Some(priority) = ["Direct", "Custom", "Static"]
                .iter()
                .position(|&s| s == mode)
            && candidate.is_none_or(|(p, _)| priority < p)
        {
            candidate = Some((
                priority,
                color_type == 1 && flags & (1 << 5) != 0 && flags & (1 << 9) == 0,
            ));
        }
    }
    let mut leds = Vec::new();
    for _ in 0..b.short()? {
        let _zone_name = b.string()?;
        b.take(12)?; // zone type, min and max
        let count = b.word()? as usize;
        let base = leds.len();
        if count > MAX_LEDS - base {
            return Err(invalid());
        }
        leds.extend((0..count).map(|i| Led::linear(i, count)));
        let size = b.short()?;
        if size != 0 {
            let mut matrix = Block(b.take(size)?);
            let height = matrix.word()? as usize;
            let width = matrix.word()? as usize;
            if height.checked_mul(width).and_then(|n| n.checked_mul(4)) != Some(matrix.0.len()) {
                return Err(invalid());
            }
            // Missing cells are UINT_MAX. Matrix indices are zone-relative.
            for cell in 0..matrix.0.len() / 4 {
                let id = matrix.word()? as usize;
                if id < count {
                    leds[base + id] = Led::linear(cell % width, width);
                    leds[base + id].cell = Some((cell / width, cell % width));
                }
            }
        }
    }
    let count = b.short()?;
    if count > MAX_LEDS {
        return Err(invalid());
    }
    let consistent = count == leds.len();
    if !consistent {
        leds = (0..count).map(|i| Led::linear(i, count)).collect();
    }
    for led in &mut leds {
        led.name = b.string()?;
        b.take(4)?; // controller-specific value, never used as an address
    }
    let colors = b.short()?;
    b.take(colors * 4)?;
    if !b.0.is_empty() {
        return Err(invalid());
    }
    let blocked = if count == 0 {
        Some("请先在 OpenRGB 配置灯珠数量")
    } else if !consistent || count != colors {
        Some("灯区与颜色数量不一致")
    } else if !matches!(candidate, Some((_, true))) {
        Some("缺少可实时写入的逐灯模式")
    } else {
        None
    };
    Ok(Layout {
        id: Identity::Sdk {
            index,
            kind,
            vendor,
            version,
            serial,
            location,
        },
        name,
        category: TYPES.get(kind as usize).copied().unwrap_or("设备"),
        leds,
        blocked,
    })
}

pub(super) struct Client(TcpStream);

// An SDK v3 index is only valid for a single inventory. If even the location
// and serial cannot distinguish two devices, a reconnect could swap them.
fn block_ambiguous(layouts: &mut [Layout]) {
    let mut seen = std::collections::HashMap::new();
    let mut duplicates = Vec::new();
    for (i, l) in layouts.iter().enumerate() {
        if let Identity::Sdk {
            kind,
            vendor,
            location,
            serial,
            ..
        } = &l.id
            && let Some(other) = seen.insert((kind, vendor, &l.name, location, serial), i)
        {
            duplicates.extend([i, other]);
        }
    }
    for i in duplicates {
        layouts[i].blocked = Some("同名设备缺少可区分的序列号或位置");
    }
}
impl Client {
    fn connect() -> io::Result<Self> {
        let socket =
            TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, 6742).into(), Duration::from_secs(1))
                .map_err(|_| {
                    io::Error::other("无法连接 127.0.0.1:6742，请启动 OpenRGB SDK 服务器")
                })?;
        Self::handshake(socket)
    }
    fn handshake(socket: TcpStream) -> io::Result<Self> {
        socket.set_nodelay(true)?;
        socket.set_write_timeout(Some(Duration::from_millis(750)))?;
        let mut client = Self(socket);
        let version = client.number(PROTOCOL, &VERSION.to_le_bytes())?;
        if version < VERSION {
            return Err(io::Error::other("需要 OpenRGB SDK 协议 3 或更高版本"));
        }
        client.send(0, CLIENT_NAME, b"MyDeviceCenter\0")?;
        Ok(client)
    }
    fn send(&mut self, index: u32, command: u32, data: &[u8]) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(16 + data.len());
        bytes.extend_from_slice(b"ORGB");
        for field in [index, command, data.len() as u32] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes.extend_from_slice(data);
        self.0.write_all(&bytes)
    }
    fn read(&mut self, mut buf: &mut [u8], deadline: Instant) -> io::Result<()> {
        while !buf.is_empty() {
            let timeout = deadline
                .checked_duration_since(Instant::now())
                .ok_or(io::ErrorKind::TimedOut)?;
            self.0.set_read_timeout(Some(timeout))?;
            let n = self.0.read(buf)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }
    fn request(&mut self, index: u32, command: u32, data: &[u8]) -> io::Result<Vec<u8>> {
        self.send(index, command, data)?;
        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut header = [0u8; 16];
        self.read(&mut header, deadline)?;
        let mut h = Block(&header);
        if h.take(4)? != b"ORGB" || h.word()? != index || h.word()? != command {
            return Err(invalid());
        }
        let size = h.word()? as usize;
        if size > MAX_PACKET {
            return Err(invalid());
        }
        let mut data = vec![0; size];
        self.read(&mut data, deadline)?;
        Ok(data)
    }
    fn number(&mut self, command: u32, data: &[u8]) -> io::Result<u32> {
        Ok(u32::from_le_bytes(
            self.request(0, command, data)?
                .try_into()
                .map_err(|_| invalid())?,
        ))
    }
    fn layout(&mut self, index: u32) -> io::Result<Layout> {
        describe(
            index,
            &self.request(index, DESCRIBE, &VERSION.to_le_bytes())?,
        )
    }
    fn inventory(&mut self) -> io::Result<Vec<Layout>> {
        let count = self.number(COUNT, &[])?;
        if count as usize > MAX_DEVICES {
            return Err(invalid());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut layouts = Vec::new();
        for i in 0..count {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            layouts.push(self.layout(i)?);
        }
        block_ambiguous(&mut layouts);
        Ok(layouts)
    }
    pub(super) fn scan() -> io::Result<Vec<Layout>> {
        Self::connect()?.inventory()
    }
    pub(super) fn open(plans: &[Plan]) -> io::Result<Self> {
        let mut client = Self::connect()?;
        client.prepare(plans)?;
        Ok(client)
    }
    fn prepare(&mut self, plans: &[Plan]) -> io::Result<()> {
        let layouts = self.inventory()?;
        for p in plans {
            let Identity::Sdk { index, .. } = p.layout.id else {
                return Err(invalid());
            };
            if p.layout.blocked.is_some() || layouts.get(index as usize) != Some(&p.layout) {
                return Err(io::Error::other("OpenRGB 设备或布局已变化，请重新检测"));
            }
        }
        Ok(())
    }
    fn unchanged(&self) -> io::Result<()> {
        // v3 sends no ACK for updates. A pending packet (e.g. device list
        // changed), EOF or socket error invalidates all cached numeric IDs.
        self.0.set_nonblocking(true)?;
        let result = self.0.peek(&mut [0]);
        self.0.set_nonblocking(false)?;
        match result {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            _ => Err(io::Error::other("OpenRGB 连接或设备列表已变化，请重新检测")),
        }
    }
    pub(super) fn show(&mut self, p: &Plan, elapsed: f32, first: bool) -> io::Result<()> {
        let Identity::Sdk { index, .. } = p.layout.id else {
            return Err(invalid());
        };
        self.unchanged()?;
        if first {
            self.send(index, CUSTOM, &[])?;
            self.unchanged()?;
        }
        let n = p.layout.leds.len();
        let mut data = Vec::with_capacity(6 + 4 * n);
        data.extend_from_slice(&((6 + 4 * n) as u32).to_le_bytes());
        data.extend_from_slice(&(n as u16).to_le_bytes());
        for color in p.colors(elapsed) {
            let [_, r, g, b] = color.to_be_bytes();
            data.extend_from_slice(&[r, g, b, 0]);
        }
        self.send(index, UPDATE, &data)
    }
}
