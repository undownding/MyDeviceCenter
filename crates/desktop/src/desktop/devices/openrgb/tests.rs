use super::*;
use crate::desktop::devices::Device;
use mdc_service::lighting::{Effect, GRADIENT};
use std::{net::TcpListener, thread};

fn keyboard(flags: u32, serial: &str) -> Vec<u8> {
    fn string(buf: &mut Vec<u8>, text: &str) {
        buf.extend_from_slice(&((text.len() + 1) as u16).to_le_bytes());
        buf.extend_from_slice(text.as_bytes());
        buf.push(0);
    }
    let mut data = vec![0; 4];
    data.extend_from_slice(&5u32.to_le_bytes());
    for text in ["TKL", "Vendor", "keyboard", "v1", serial, "USB"] {
        string(&mut data, text);
    }
    data.extend_from_slice(&[1, 0, 0, 0, 0, 0]);
    string(&mut data, "Direct");
    for v in [0, flags, 0, 0, 0, 100, 0, 0, 0, 50, 0, 1] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    data.extend_from_slice(&[0, 0, 1, 0]);
    string(&mut data, "Keys");
    for field in [2u32, 2, 2, 2] {
        data.extend_from_slice(&field.to_le_bytes());
    }
    data.extend_from_slice(&20u16.to_le_bytes());
    for field in [1u32, 3, 1, u32::MAX, 0] {
        data.extend_from_slice(&field.to_le_bytes());
    }
    data.extend_from_slice(&2u16.to_le_bytes());
    for key in ["Key: D", "Key: A"] {
        string(&mut data, key);
        data.extend_from_slice(&0u32.to_le_bytes());
    }
    data.extend_from_slice(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let len = data.len() as u32;
    data[..4].copy_from_slice(&len.to_le_bytes());
    data
}

#[test]
fn matrix_maps_columns_instead_of_wire_order_and_paint_obeys_brightness() {
    let mut d = Device::new(describe(0, &keyboard(32, "id")).unwrap());
    assert_eq!(d.layout.category, "键盘");
    let effect = Effect {
        mode: GRADIENT,
        color: 0xaa5500,
        end_color: Some(0x0000ff),
        ..Effect::default()
    };
    assert!(d.plan(effect).is_none());
    d.selected = true;
    assert_eq!(
        d.plan(effect).unwrap().colors(0.).collect::<Vec<_>>(),
        [0x0000ff, 0xaa5500]
    );
    d.custom = true;
    d.fill(0xff8000, |_, name| name == "Key: A");
    let p = d
        .plan(Effect {
            brightness: 50,
            mode: 4,
            ..effect
        })
        .unwrap();
    assert_eq!(p.colors(0.4).collect::<Vec<_>>(), [0, 0x7f4000]);
    assert!(!p.animated());
}

#[test]
fn unsafe_or_unusable_modes_are_listed_but_cannot_be_applied() {
    for flags in [0, 32 | 512] {
        let mut d = Device::new(describe(0, &keyboard(flags, "id")).unwrap());
        d.selected = true;
        assert!(d.layout.blocked.is_some());
        assert!(d.plan(Effect::default()).is_none());
    }
}

#[test]
fn duplicate_controllers_need_distinct_stable_identifiers() {
    let mut devices: Vec<_> = ["A", "B", "A"]
        .into_iter()
        .enumerate()
        .map(|(i, serial)| describe(i as u32, &keyboard(32, serial)).unwrap())
        .collect();
    block_ambiguous(&mut devices);
    assert!(devices[0].blocked.is_some());
    assert!(devices[1].blocked.is_none());
    assert!(devices[2].blocked.is_some());
}

#[test]
fn truncated_blocks_and_oversized_fields_are_rejected_without_panics() {
    let mut packet = keyboard(32, "id");
    for n in 4..packet.len() {
        packet[..4].copy_from_slice(&(n as u32).to_le_bytes());
        assert!(describe(0, &packet[..n]).is_err());
    }
    let n = packet.len() as u32;
    packet[..4].copy_from_slice(&n.to_le_bytes());
    packet[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(describe(0, &packet).is_err());
}

fn packet(stream: &mut TcpStream, command: u32, payload: &[u8], reply: Option<&[u8]>) {
    let mut header = [0; 16];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(&header[..8], b"ORGB\0\0\0\0");
    assert_eq!(&header[8..12], &command.to_le_bytes());
    assert_eq!(&header[12..], &(payload.len() as u32).to_le_bytes());
    let mut bytes = vec![0; payload.len()];
    stream.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, payload);
    if let Some(data) = reply {
        header[12..].copy_from_slice(&(data.len() as u32).to_le_bytes());
        stream.write_all(&header).unwrap();
        stream.write_all(data).unwrap();
    }
}

#[test]
fn loopback_negotiates_v3_and_rechecks_identity_before_custom_mode_and_rgbx_frame() {
    for swapped in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut s = listener.accept().unwrap().0;
            s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            packet(&mut s, 40, &[3, 0, 0, 0], Some(&[6, 0, 0, 0]));
            packet(&mut s, 50, b"MyDeviceCenter\0", None);
            for serial in ["A", if swapped { "B" } else { "A" }] {
                packet(&mut s, 0, &[], Some(&[1, 0, 0, 0]));
                packet(&mut s, 1, &[3, 0, 0, 0], Some(&keyboard(32, serial)));
            }
            if !swapped {
                packet(&mut s, 1100, &[], None);
                packet(
                    &mut s,
                    1050,
                    &[14, 0, 0, 0, 2, 0, 0xab, 0xcd, 0xef, 0, 0xab, 0xcd, 0xef, 0],
                    None,
                );
            }
            assert_eq!(s.read(&mut [0]).unwrap(), 0);
        });
        let mut c = Client::handshake(TcpStream::connect(addr).unwrap()).unwrap();
        let mut d = Device::new(c.inventory().unwrap().remove(0));
        d.selected = true;
        let plans = [d
            .plan(Effect {
                color: 0xabcdef,
                ..Effect::default()
            })
            .unwrap()];
        let checked = c.prepare(&plans);
        if swapped {
            assert!(checked.is_err())
        } else {
            checked.unwrap();
            c.show(&plans[0], 0., true).unwrap();
        }
        drop(c);
        server.join().unwrap();
    }
}
