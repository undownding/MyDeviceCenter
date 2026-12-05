use super::*;
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default)]
struct State {
    assigned: Vec<u8>,
    remaining: usize,
    pointers: BTreeMap<u8, u16>,
    staging: BTreeMap<u16, u8>,
    writes: Vec<(u8, u16, u8)>,
    shared_reads: usize,
}

struct BootBus {
    state: RefCell<State>,
    occupied: Vec<u8>,
    bad_firmware: bool,
    failed_address: Option<u8>,
    fail_allocation: bool,
    selectors: Vec<u8>,
}
impl Default for BootBus {
    fn default() -> Self {
        Self {
            state: RefCell::new(State {
                remaining: 2,
                ..State::default()
            }),
            occupied: vec![0x20],
            bad_firmware: false,
            failed_address: None,
            fail_allocation: false,
            selectors: vec![0, 1],
        }
    }
}
impl Smbus for BootBus {
    fn read_byte(&self, addr: u8, cmd: u8) -> io::Result<u8> {
        assert!(addr == SHARED || ADDRESSES.contains(&addr));
        if self.failed_address == Some(addr) {
            return Err(io::Error::other("transfer timeout"));
        }
        let mut state = self.state.borrow_mut();
        if addr == SHARED {
            state.shared_reads += 1;
        }
        if self.occupied.contains(&addr) {
            return Ok(0);
        }
        if !state.assigned.contains(&addr) && !(addr == SHARED && state.remaining > 0) {
            return Err(io::Error::from_raw_os_error(433));
        }
        if (0xa0..=0xaf).contains(&cmd) {
            return Ok(cmd - 0xa0);
        }
        assert_eq!(cmd, 0x81);
        let reg = state.pointers[&addr];
        Ok(match reg {
            0x1000 if self.bad_firmware => b'?',
            0x1000..=0x100f => FIRMWARE[(reg - 0x1000) as usize],
            0x1025..=0x102a => b"Micron"[(reg - 0x1025) as usize],
            0x102b..=0x103f | 0x820f | 0x8300..=0x8307 | 0x8340..=0x8347 | 0x8380..=0x8387 => 0,
            _ => panic!("unexpected register read {reg:04X}"),
        })
    }
    fn write_word(&self, addr: u8, cmd: u8, value: u16) -> io::Result<()> {
        assert!(addr == SHARED || self.state.borrow().assigned.contains(&addr));
        assert_eq!(cmd, 0);
        self.state
            .borrow_mut()
            .pointers
            .insert(addr, value.swap_bytes());
        Ok(())
    }
    fn write_byte(&self, addr: u8, cmd: u8, value: u8) -> io::Result<()> {
        // This mock rejects every color, mode, SPD and save command. Boot setup
        // is only allowed to send the documented three address-allocation bytes.
        assert_eq!((addr, cmd), (SHARED, 1));
        let mut state = self.state.borrow_mut();
        let reg = state.pointers[&addr];
        assert!(matches!(reg, 0x82ee..=0x82f0));
        state.staging.insert(reg, value);
        state.writes.push((addr, reg, value));
        if reg == 0x82f0 {
            assert_eq!(value, 0xf0);
            let target = state.staging[&0x82ef] >> 1;
            assert!(ADDRESSES.contains(&target));
            assert!(!self.occupied.contains(&target));
            assert!(!state.assigned.contains(&target));
            if !self.fail_allocation && self.selectors.contains(&state.staging[&0x82ee]) {
                assert!(state.remaining > 0);
                state.remaining -= 1;
                state.assigned.push(target);
            }
        }
        Ok(())
    }
}
const INFO: MemoryInfo = MemoryInfo {
    name: "Ballistix",
    count: 2,
    leds: 8,
};

#[test]
fn boot_detection_is_read_only_and_control_assigns_then_verifies_the_pair() {
    let bus = BootBus::default();
    Crucial.detect(&bus, INFO, &mut io::sink()).unwrap();
    assert!(bus.state.borrow().writes.is_empty());
    assert!(bus.state.borrow().assigned.is_empty());
    Crucial.prepare(&bus, INFO, &mut io::sink()).unwrap();
    assert_eq!(
        Crucial.discover(&bus, INFO, &mut io::sink()).unwrap(),
        [0x39, 0x3a]
    );
    assert_eq!(
        bus.state.borrow().writes,
        [
            (SHARED, 0x82ee, 0),
            (SHARED, 0x82ef, 0x72),
            (SHARED, 0x82f0, 0xf0),
            (SHARED, 0x82ee, 1),
            (SHARED, 0x82ef, 0x74),
            (SHARED, 0x82f0, 0xf0),
        ]
    );
    let count = bus.state.borrow().writes.len();
    Crucial.prepare(&bus, INFO, &mut io::sink()).unwrap();
    assert_eq!(bus.state.borrow().writes.len(), count);
}

#[test]
fn occupied_slaves_are_never_reassigned_and_partial_setup_can_resume() {
    let bus = BootBus {
        occupied: vec![0x20, 0x39],
        ..BootBus::default()
    };
    Crucial.prepare(&bus, INFO, &mut io::sink()).unwrap();
    assert_eq!(bus.state.borrow().assigned, [0x3a, 0x3b]);
    let bus = BootBus::default();
    bus.state.borrow_mut().assigned.push(0x39);
    bus.state.borrow_mut().remaining = 1;
    Crucial.prepare(&bus, INFO, &mut io::sink()).unwrap();
    assert_eq!(bus.state.borrow().assigned, [0x39, 0x3a]);
    assert_eq!(bus.state.borrow().writes.len(), 3);
}

#[test]
fn unknown_firmware_transfer_errors_and_full_address_space_block_allocation() {
    for bus in [
        BootBus {
            bad_firmware: true,
            ..BootBus::default()
        },
        BootBus {
            failed_address: Some(0x39),
            ..BootBus::default()
        },
        BootBus {
            occupied: ADDRESSES.to_vec(),
            ..BootBus::default()
        },
    ] {
        assert!(Crucial.prepare(&bus, INFO, &mut io::sink()).is_err());
        assert!(bus.state.borrow().writes.is_empty());
    }
}

#[test]
fn failed_allocation_and_extra_shared_devices_never_produce_a_writable_pair() {
    let bus = BootBus {
        fail_allocation: true,
        ..BootBus::default()
    };
    assert!(Crucial.prepare(&bus, INFO, &mut io::sink()).is_err());
    assert_eq!(bus.state.borrow().writes.len(), 12);
    let bus = BootBus::default();
    bus.state.borrow_mut().remaining = 3;
    assert!(Crucial.prepare(&bus, INFO, &mut io::sink()).is_err());
    assert_eq!(bus.state.borrow().remaining, 1);
    let writes = bus.state.borrow().writes.len();
    assert!(Crucial.prepare(&bus, INFO, &mut io::sink()).is_err());
    assert!(Crucial.detect(&bus, INFO, &mut io::sink()).is_err());
    assert_eq!(bus.state.borrow().writes.len(), writes);
}

#[test]
fn populated_second_and_fourth_slots_are_not_skipped_for_a_two_dimm_kit() {
    let bus = BootBus {
        selectors: vec![1, 3],
        ..BootBus::default()
    };
    Crucial.prepare(&bus, INFO, &mut io::sink()).unwrap();
    assert_eq!(
        Crucial.discover(&bus, INFO, &mut io::sink()).unwrap(),
        [0x39, 0x3a]
    );
    let selectors: Vec<_> = bus
        .state
        .borrow()
        .writes
        .iter()
        .filter(|(_, reg, _)| *reg == 0x82ee)
        .map(|(_, _, value)| *value)
        .collect();
    assert_eq!(selectors, [0, 1, 2, 3]);
}

#[test]
fn empty_slots_do_not_consume_the_only_two_free_addresses() {
    let bus = BootBus {
        selectors: vec![1, 3],
        occupied: ADDRESSES
            .into_iter()
            .filter(|addr| ![0x39, 0x3a].contains(addr))
            .collect(),
        ..BootBus::default()
    };
    Crucial.prepare(&bus, INFO, &mut io::sink()).unwrap();
    assert_eq!(
        Crucial.discover(&bus, INFO, &mut io::sink()).unwrap(),
        [0x39, 0x3a]
    );
}
