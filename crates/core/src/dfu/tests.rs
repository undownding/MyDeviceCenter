use super::{
    protocol::{Dfu, Memory, flash},
    *,
};
use std::collections::HashSet;

fn firmware(vid: u16, pid: u16, product: &str) -> Vec<u8> {
    let mut bytes = vec![0x55; 8196];
    bytes[..8].copy_from_slice(&[0, 4, 0, 0x20, 0xbd, 2, 0, 8]);
    let [v0, v1] = vid.to_le_bytes();
    let [p0, p1] = pid.to_le_bytes();
    bytes[512..530].copy_from_slice(&[18, 1, 0, 2, 0, 0, 0, 64, v0, v1, p0, p1, 1, 0, 1, 2, 3, 1]);
    let text: Vec<u8> = product.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes[600] = text.len() as u8 + 2;
    bytes[601] = 3;
    bytes[602..602 + text.len()].copy_from_slice(&text);
    bytes
}

#[test]
fn catalog_only_accepts_unique_app_ids_or_explicit_revisions_and_layouts() {
    let mut unique = HashSet::new();
    for model in models() {
        assert_ne!(model.ids(), ROM);
        assert!(unique.insert((model.vid, model.pid, model.product)));
        let bytes = firmware(model.vid, model.pid, model.product.unwrap_or(model.name));
        assert_eq!(Image::parse(bytes).unwrap().model(), model);
    }
    assert_eq!(unique.len(), 95);
    for (vid, pid) in [
        ROM,
        (0x3434, 0x0100),
        (0x3434, 0x0140),
        (0x3434, 0x01e0),
        (0x359b, 4),
        (0x320f, 0x5044),
    ] {
        assert!(Image::parse(firmware(vid, pid, "unknown")).is_err());
    }
    let mut rev2 = firmware(0x320f, 0x5044, "GMMK Pro ANSI");
    rev2[512 + 12] = 2;
    assert!(Image::parse(rev2).is_err());
}

#[test]
fn rejects_ambiguous_descriptors_broken_vectors_and_oversize() {
    let original = firmware(0x19f5, 0x3246, "NuPhy Air75 V2");
    for n in [0, 8, 500, original.len() - 1] {
        assert!(Image::parse(original[..n].to_vec()).is_err());
    }
    for (i, value) in [(3, 0x10), (4, 0), (7, 0), (513, 2), (519, 5)] {
        let mut bytes = original.clone();
        bytes[i] = value;
        assert!(Image::parse(bytes).is_err());
    }
    let mut duplicate = original.clone();
    duplicate.copy_within(512..530, 720);
    assert!(Image::parse(duplicate).is_err());
    let mut huge = original;
    huge.resize(128 * 1024, 0);
    assert!(Image::parse(huge).is_err());
}

#[test]
fn requires_dfuse_read_write_support_and_single_contiguous_internal_flash() {
    let cfg = [
        9, 2, 18, 0, 1, 1, 0, 0x80, 0x32, 9, 0x21, 0x0b, 0xff, 0, 0, 8, 0x1a, 1,
    ];
    assert_eq!(usb::transfer_size(&cfg).unwrap(), 2048);
    for i in 0..cfg.len() {
        assert!(usb::transfer_size(&cfg[..i]).is_err());
    }
    for i in [0, 1, 4, 9, 10, 11, 16] {
        let mut invalid = cfg;
        invalid[i] = 0;
        assert!(usb::transfer_size(&invalid).is_err());
    }
    let good = "@Internal Flash  /0x08000000/0128*0002Kg";
    let memory = Memory::parse(good, 2048).unwrap();
    assert_eq!(memory.flash, 256 * 1024);
    assert!(memory.check(Chip::STM32F072, 10000).is_err());
    assert!(
        memory
            .check(Chip::STM32L432, memory.flash - RESERVE + 1)
            .is_err()
    );
    assert!(Memory::parse(good, 4096).is_err());
    for bad in [
        good.replace("Internal Flash", "Option Bytes"),
        good.replace("0800", "0801"),
        good.replace("Kg", "Ka"),
        good.replace("0002", "0004"),
        format!("{good},01*002Kg"),
    ] {
        assert!(Memory::parse(&bad, 2048).is_err());
    }
}

struct Sim {
    flash: Vec<u8>,
    address: usize,
    state: u8,
    erase: Vec<usize>,
    mismatch: bool,
    fail_status: bool,
    left: bool,
}
impl Sim {
    fn new(image: &Image) -> Self {
        let mut flash = vec![0xa5; 128 * 1024];
        flash[1016..1034].copy_from_slice(&image.bytes[512..530]);
        flash[4..8].copy_from_slice(&0x0800_0201u32.to_le_bytes());
        Self {
            flash,
            address: 0,
            state: 2,
            erase: Vec::new(),
            mismatch: false,
            fail_status: false,
            left: false,
        }
    }
}

impl Dfu for Sim {
    fn input(&mut self, request: u8, value: u16, data: &mut [u8]) -> io::Result<()> {
        match (request, value) {
            (5, 0) => data[0] = self.state,
            (3, 0) => {
                self.state = match self.state {
                    3 => 4,
                    4 => 5,
                    6 => 7,
                    _ => panic!("unexpected GETSTATUS"),
                };
                data[4] = self.state;
                if self.fail_status {
                    data[0] = 3;
                }
            }
            (2, 2) => {
                assert_eq!(self.state, 2);
                data.copy_from_slice(&self.flash[self.address..self.address + data.len()]);
                if self.mismatch && !self.erase.is_empty() {
                    data[0] ^= 1;
                }
                self.state = 9;
            }
            _ => panic!("unexpected DFU request"),
        }
        Ok(())
    }
    fn output(&mut self, request: u8, value: u16, data: &[u8]) -> io::Result<()> {
        if request == 6 {
            assert!(matches!(self.state, 5 | 9));
            self.state = 2;
            return Ok(());
        }
        assert_eq!(request, 1);
        assert!(matches!(self.state, 2 | 5));
        self.state = 3;
        match (value, data) {
            (0, []) => {
                assert_eq!(self.address, 0);
                self.state = 6;
                self.left = true;
            }
            (0, [command, a, b, c, d]) => {
                let addr = (u32::from_le_bytes([*a, *b, *c, *d]) - BASE) as usize;
                match command {
                    0x21 => self.address = addr,
                    0x41 => {
                        assert!(addr.is_multiple_of(PAGE));
                        self.erase.push(addr);
                        self.flash[addr..addr + PAGE].fill(0xff);
                    }
                    _ => panic!("unexpected command"),
                }
            }
            (2, payload) => {
                assert!(!payload.is_empty() && payload.len().is_multiple_of(8));
                let dst = &mut self.flash[self.address..self.address + payload.len()];
                assert!(dst.iter().all(|&v| v == 0xff));
                dst.copy_from_slice(payload);
            }
            _ => panic!("unexpected block number or mass erase"),
        }
        Ok(())
    }
}

#[test]
fn dfu_programs_only_required_pages_and_checks_each_block_before_exit() {
    let image = Image::parse(firmware(0x3434, 0x0311, "Keychron V1")).unwrap();
    for chunk in [1024, 2048] {
        let mut sim = Sim::new(&image);
        let mem = Memory::parse("@Internal Flash /0x08000000/064*002Kg", chunk).unwrap();
        let mut reported = vec![];
        flash(&mut sim, &mem, &image, |percent| reported.push(percent)).unwrap();
        assert_eq!(reported, [0, 20, 40, 60, 80, 100]);
        assert!(sim.left);
        assert_eq!(sim.erase, [0, 2048, 4096, 6144, 8192]);
        assert_eq!(sim.flash[..image.size], image.bytes);
        assert!(sim.flash[image.size..10240].iter().all(|&b| b == 0xff));
        assert!(sim.flash[10240..].iter().all(|&b| b == 0xa5));
    }
}

#[test]
fn wrong_state_protected_memory_or_readback_mismatch_stops_before_reboot() {
    let image = Image::parse(firmware(0x359b, 1, "SENSE75")).unwrap();
    let mem = Memory::parse("@Internal Flash /0x08000000/064*002Kg", 2048).unwrap();
    for cause in 0..5 {
        let mut sim = Sim::new(&image);
        match cause {
            0 => sim.state = 10,
            1 => sim.fail_status = true,
            2 => sim.flash.fill(0xff),
            3 => sim.flash[1026] ^= 1,
            _ => sim.mismatch = true,
        }
        assert!(flash(&mut sim, &mem, &image, |_| {}).is_err());
        assert!(!sim.left);
        if cause < 4 {
            assert!(sim.erase.is_empty());
        } else {
            assert_eq!(sim.erase, [0, PAGE]);
        }
    }
}
