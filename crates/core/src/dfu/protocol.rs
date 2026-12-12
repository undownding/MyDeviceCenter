//! ST AN3156. Use only the main flash on alternate setting 0, address each
//! transfer explicitly (block 2), and never issue mass erase or unprotect.
use super::{BASE, Chip, Image, PAGE, RESERVE, invalid};
use std::{io, thread, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Memory {
    pub flash: usize,
    pub chunk: usize,
}

impl Memory {
    pub fn parse(description: &str, chunk: usize) -> io::Result<Self> {
        let bad = || invalid("不支持此 DFU 内部闪存布局或传输大小");
        let (region, layout) = description.split_once('/').ok_or_else(bad)?;
        let layout = layout.strip_prefix("0x08000000/").ok_or_else(bad)?;
        let (pages, width) = layout
            .strip_suffix("Kg")
            .and_then(|s| s.split_once('*'))
            .ok_or_else(bad)?;
        let pages: usize = pages.parse().map_err(|_| bad())?;
        if region.trim() != "@Internal Flash"
            || !matches!(pages, 32 | 64 | 128)
            || width.parse::<usize>() != Ok(2)
            || !matches!(chunk, 1024 | 2048)
        {
            return Err(bad());
        }
        Ok(Self {
            flash: pages * PAGE,
            chunk,
        })
    }

    pub fn check(&self, chip: Chip, size: usize) -> io::Result<()> {
        if self.flash > chip.max_flash() || size.next_multiple_of(PAGE) > self.flash - RESERVE {
            return Err(invalid("DFU 容量与主控不符或固件侵入末尾预留区"));
        }
        Ok(())
    }
}

pub(super) trait Dfu {
    fn input(&mut self, request: u8, value: u16, buf: &mut [u8]) -> io::Result<()>;
    fn output(&mut self, request: u8, value: u16, data: &[u8]) -> io::Result<()>;

    fn idle(&mut self) -> io::Result<()> {
        let mut state = [0];
        self.input(5, 0, &mut state)?;
        if state[0] != 2 {
            return Err(invalid("DFU 未处于空闲状态，请重新进入引导模式"));
        }
        Ok(())
    }

    fn status(&mut self) -> io::Result<(u8, u32)> {
        let mut status = [0; 6];
        self.input(3, 0, &mut status)?;
        if status[0] != 0 {
            return Err(io::Error::other(format!("DFU 错误 0x{:02X}", status[0])));
        }
        Ok((
            status[4],
            u32::from_le_bytes([status[1], status[2], status[3], 0]),
        ))
    }

    fn download(&mut self, block: u16, data: &[u8]) -> io::Result<()> {
        self.output(1, block, data)?;
        let (state, ms) = self.status()?;
        if state != 4 || ms > 5000 {
            return Err(invalid("DFU 未接受命令或等待时间异常"));
        }
        thread::sleep(Duration::from_millis(u64::from(ms)));
        if self.status()?.0 != 5 {
            return Err(invalid("DFU 操作未完成"));
        }
        Ok(())
    }

    fn address(&mut self, command: u8, offset: usize) -> io::Result<()> {
        let mut data = [command, 0, 0, 0, 0];
        data[1..].copy_from_slice(&(BASE + offset as u32).to_le_bytes());
        self.download(0, &data)
    }

    fn abort(&mut self) -> io::Result<()> {
        self.output(6, 0, &[])?;
        self.idle()
    }

    fn read_at(&mut self, offset: usize, data: &mut [u8]) -> io::Result<()> {
        self.address(0x21, offset)?;
        self.abort()?;
        self.input(2, 2, data)?;
        self.abort()
    }
}

// A different STM32 could have been plugged into the same port. Check the
// existing application's descriptor before erasing, keeping only a rolling
// window and never reading the reserved settings area.
fn confirm_application(io: &mut impl Dfu, mem: &Memory, image: &Image) -> io::Result<()> {
    const OVERLAP: usize = 64;
    let mut buf = vec![0; mem.chunk + OVERLAP];
    let mut found = false;
    let mut layout = image.model.product.is_none();
    for offset in (0..mem.flash - RESERVE).step_by(mem.chunk) {
        io.read_at(offset, &mut buf[OVERLAP..])?;
        if offset == 0 {
            let reset = u32::from_le_bytes(buf[OVERLAP + 4..OVERLAP + 8].try_into().unwrap());
            if reset & 1 == 0 || !(BASE..BASE + mem.flash as u32).contains(&reset) {
                break;
            }
        }
        for d in buf.windows(18).filter(|d| super::device_descriptor(d)) {
            if super::ids(d) != image.model.ids()
                || (image.model.product.is_some() && d[12..14] != [1, 0])
            {
                return Err(invalid("原固件的键盘型号或版本不匹配，未擦除闪存"));
            }
            found = true;
        }
        layout |= image
            .model
            .product
            .is_some_and(|s| super::usb_string(&buf, s));
        if found && layout {
            return Ok(());
        }
        buf.copy_within(mem.chunk.., 0);
    }
    Err(invalid("无法核对原键盘固件或布局，未擦除闪存"))
}

pub(super) fn flash(
    io: &mut impl Dfu,
    mem: &Memory,
    image: &Image,
    progress: impl FnMut(usize),
) -> io::Result<()> {
    mem.check(image.model.chip, image.size)?;
    io.idle()?;
    confirm_application(io, mem, image)?;
    program(io, mem, &image.bytes, progress).map_err(|error| {
        io::Error::other(format!(
            "写入或回读未完成。请保留 DFU 连接，使用厂商工具恢复对应固件。{error}"
        ))
    })?;
    // Only request a reboot after the complete image was verified.
    let leave = io
        .address(0x21, 0)
        .and_then(|_| io.output(1, 0, &[]))
        .and_then(|_| io.status());
    if !matches!(leave, Ok((7, _))) {
        return Err(io::Error::other(
            "固件回读一致，未确认退出 DFU。请检查键盘是否重启，无需立即重刷",
        ));
    }
    Ok(())
}

fn program(
    io: &mut impl Dfu,
    mem: &Memory,
    bytes: &[u8],
    mut progress: impl FnMut(usize),
) -> io::Result<()> {
    // Invalidate the reset vector first and restore that page last, so a
    // partial transfer never intentionally boots into a mixed application.
    progress(0);
    io.address(0x41, 0)?;
    let pages = bytes.len().div_ceil(PAGE);
    for (index, page) in (1..pages).chain(std::iter::once(0)).enumerate() {
        let start = page * PAGE;
        if page != 0 {
            io.address(0x41, start)?;
        }
        let payload = &bytes[start..bytes.len().min(start + PAGE)];
        // Within page zero the vector table itself is programmed last.
        let chunks = payload.chunks(mem.chunk).enumerate();
        for (i, data) in chunks.rev() {
            let offset = start + i * mem.chunk;
            let mut aligned = data.to_vec();
            aligned.resize(data.len().next_multiple_of(8), 0xff);
            io.address(0x21, offset)?;
            io.download(2, &aligned)?;
            let mut actual = vec![0; aligned.len()];
            io.read_at(offset, &mut actual)?;
            if actual != aligned {
                return Err(io::Error::other(format!("偏移 0x{offset:X} 回读不一致")));
            }
        }
        progress((index + 1) * 100 / pages);
    }
    Ok(())
}
