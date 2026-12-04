//! MX 1.1 TKL ANSI. Desktop order is left to right, top to bottom.
use super::{Keyboard, KeyboardMode, checked_cherry_report, exchange};
use std::io;

pub const TKL_KEYS: usize = 87;
const SLOTS: usize = 126;
const CHUNK: usize = 54; // 18 whole RGB triples, seven reports.

// Verified against the 01BC/0102 factory layout and index table. The ISO key,
// regional keys, extra CHERRY key and unused positions are outside the editor.
#[rustfmt::skip]
const LED: [usize; TKL_KEYS] = [
    0, 12, 18, 24, 30, 36, 42, 48, 54, 60, 66, 72, 78, 84, 90, 96,
    1, 7, 13, 19, 25, 31, 37, 43, 49, 55, 61, 67, 73, 79, 85, 91, 97,
    2, 8, 14, 20, 26, 32, 38, 44, 50, 56, 62, 68, 74, 80, 86, 92, 98,
    3, 9, 15, 21, 27, 33, 39, 45, 51, 57, 63, 69, 81,
    4, 16, 22, 28, 34, 40, 46, 52, 58, 64, 70, 82, 94,
    5, 11, 17, 41, 65, 71, 77, 83, 89, 95, 101,
];

fn table(colors: &[u32; TKL_KEYS]) -> [u8; SLOTS * 3] {
    let mut bytes = [0; SLOTS * 3];
    for (slot, color) in LED.into_iter().zip(colors) {
        bytes[slot * 3..slot * 3 + 3].copy_from_slice(&color.to_be_bytes()[1..]);
    }
    bytes
}

fn request(op: u8, offset: usize, len: usize) -> [u8; 64] {
    let mut p = [0; 64];
    p[0] = 4;
    p[3] = op;
    p[4] = len as u8;
    p[5..7].copy_from_slice(&(offset as u16).to_le_bytes());
    p
}

fn send_table(
    colors: &[u32; TKL_KEYS],
    mut send: impl FnMut([u8; 64]) -> io::Result<()>,
) -> io::Result<()> {
    let bytes = table(colors);
    send(checked_cherry_report(request(1, 0, 0)))?;
    let result = bytes.chunks(CHUNK).enumerate().try_for_each(|(i, chunk)| {
        let mut p = request(0x0b, i * CHUNK, chunk.len());
        p[8..8 + chunk.len()].copy_from_slice(chunk);
        send(checked_cherry_report(p))
    });
    // Always close a started session, including after a failed colour report.
    let end = send(checked_cherry_report(request(2, 0, 0)));
    result.and(end)
}

impl Keyboard {
    fn key_report(&self, p: [u8; 64]) -> io::Result<[u8; 64]> {
        let reply = exchange(&self.dev, p)?;
        if reply[3..7] != p[3..7] || matches!(reply[7], 0xfe | 0xff) {
            return Err(io::Error::other(format!(
                "逐键灯效命令 {:02X} 回复不匹配，收到 {:02X?}",
                p[3],
                &reply[3..8]
            )));
        }
        Ok(reply)
    }

    /// Replace the custom RGB table once. No remapping or macro commands.
    pub fn show_keys(&self, colors: &[u32; TKL_KEYS]) -> io::Result<()> {
        let mut index = [0; SLOTS];
        for (i, chunk) in index.chunks_mut(CHUNK).enumerate() {
            let reply =
                self.key_report(checked_cherry_report(request(0x1b, i * CHUNK, chunk.len())))?;
            chunk.copy_from_slice(&reply[8..8 + chunk.len()]);
        }
        if LED.iter().any(|&slot| index[slot] as usize != slot) {
            return Err(io::Error::other("键盘灯位表与 MX 1.1 TKL 不符，未写入"));
        }
        if self.settings()?.lights_off {
            return Err(io::Error::other("键盘背光开关已关闭，请先开启背光"));
        }
        self.set(KeyboardMode::Custom, 0, 100, 50)?;
        send_table(colors, |p| self.key_report(p).map(|_| ()))?;
        let settings = self.settings()?;
        if settings.effect_id != 8 || settings.brightness_level != 4 || settings.lights_off {
            return Err(io::Error::other("键盘未确认逐键模式"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tkl_colors_use_distinct_slots_and_complete_rgb_reports() {
        let colors = std::array::from_fn(|i| 0x234500 + i as u32);
        let mut packets = Vec::new();
        send_table(&colors, |p| {
            packets.push(p);
            Ok(())
        })
        .unwrap();
        assert_eq!(packets.len(), 9);
        assert_eq!((packets[0][3], packets[8][3]), (1, 2));
        let mut bytes = Vec::new();
        for p in &packets[1..8] {
            assert_eq!(p[0], 4);
            assert_eq!(&p[3..5], &[0x0b, 54]);
            assert_eq!(u16::from_le_bytes([p[5], p[6]]) as usize, bytes.len());
            assert_eq!(
                u16::from_le_bytes([p[1], p[2]]),
                p[3..].iter().map(|&b| b as u16).sum::<u16>()
            );
            bytes.extend_from_slice(&p[8..62]);
        }
        assert_eq!(bytes.len(), 378);
        for (i, slot) in LED.into_iter().enumerate() {
            assert_eq!(&bytes[slot * 3..slot * 3 + 3], &[0x23, 0x45, i as u8]);
        }
        assert_eq!(
            bytes
                .as_chunks::<3>()
                .0
                .iter()
                .filter(|c| **c != [0, 0, 0])
                .count(),
            TKL_KEYS
        );
        assert_eq!([LED[35], LED[51], LED[52], LED[53]], [14, 9, 15, 21]);
        assert_eq!([LED[75], LED[84], LED[85], LED[86]], [94, 89, 95, 101]);
    }

    #[test]
    fn failed_chunk_ends_the_session_without_more_colors() {
        let mut ops = Vec::new();
        assert!(
            send_table(&[0; TKL_KEYS], |p| {
                ops.push(p[3]);
                if p[3] == 0x0b {
                    return Err(io::Error::other("failed"));
                }
                Ok(())
            })
            .is_err()
        );
        assert_eq!(ops, [1, 0x0b, 2]);
    }
}
