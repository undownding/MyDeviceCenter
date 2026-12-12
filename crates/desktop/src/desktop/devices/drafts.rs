//! Local paint drafts. Neither serial numbers nor device paths are file names.
//! A restored draft never grants a device permission to start playback.
use super::{Device, Identity, Layout, MAX_LEDS};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
};

fn path(layout: &Layout) -> Option<PathBuf> {
    let mut hash = Sha256::new();
    let mut field = |s: &str| {
        hash.update((s.len() as u64).to_le_bytes());
        hash.update(s.as_bytes());
    };
    match &layout.id {
        Identity::Windows(id) => {
            field("windows");
            field(id);
        }
        Identity::Sdk {
            vendor,
            serial,
            location,
            version,
            ..
        } => {
            field("openrgb");
            for text in [vendor, serial, location, version] {
                field(text);
            }
        }
    }
    field(layout.category);
    field(&layout.name);
    for led in &layout.leds {
        field(&led.name);
    }
    for led in &layout.leds {
        hash.update(led.position.to_le_bytes());
        if let Some((row, col)) = led.cell {
            hash.update((row as u64).to_le_bytes());
            hash.update((col as u64).to_le_bytes());
        }
    }
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("MyDeviceCenter/lighting-drafts")
            .join(format!("{:x}.json", hash.finalize())),
    )
}

fn decode(data: &[u8], count: usize) -> Option<Vec<u32>> {
    let paint: Vec<u32> = serde_json::from_slice(data).ok()?;
    (paint.len() == count && paint.iter().all(|&color| color <= 0xffffff)).then_some(paint)
}

pub(super) fn restore(layout: Layout) -> Device {
    let mut d = Device::new(layout);
    let mut data = Vec::new();
    if d.layout.blocked.is_none()
        && let Some(file) = path(&d.layout)
        && let Ok(input) = fs::File::open(file)
        && input
            .take((MAX_LEDS * 10) as u64)
            .read_to_end(&mut data)
            .is_ok()
        && let Some(paint) = decode(&data, d.paint.len())
    {
        d.paint = paint;
        d.custom = true;
        d.draft_note = "已载入配色";
    }
    d
}

pub(super) fn save(d: &Device) -> io::Result<()> {
    let file = path(&d.layout).ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(file.parent().unwrap())?;
    let data = serde_json::to_vec(&d.paint)?;
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let mut output = fs::File::create_new(&tmp)?;
    let written = output.write_all(&data).and_then(|_| output.sync_all());
    drop(output);
    let result = written.and_then(|_| fs::rename(&tmp, file));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_requires_matching_led_count_and_rgb24() {
        assert_eq!(decode(b"[0,16777215]", 2), Some(vec![0, 0xffffff]));
        assert!(decode(b"[1]", 2).is_none());
        assert!(decode(b"[1,16777216]", 2).is_none());
    }
}
