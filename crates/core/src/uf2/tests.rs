use super::*;

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn sample(profile: Profile) -> Vec<u8> {
    let mut bytes = vec![0; BLOCK * 3];
    let rp = profile == Profile::Rp2040;
    for (i, b) in bytes.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
        for (j, field) in [
            0x0a32_4655,
            0x9e5d_5157,
            0x2000,
            profile.start() + i as u32 * 256,
            256,
            i as u32,
            3,
            if rp { RP2040 } else { NRF52840 },
        ]
        .into_iter()
        .enumerate()
        {
            put(b, 4 * j, field);
        }
        put(b, 508, 0x0ab1_6f30);
    }
    let table = if rp {
        let crc = boot_crc(&bytes[32..284]);
        put(&mut bytes, 284, crc);
        BLOCK + 32
    } else {
        32
    };
    put(&mut bytes, table, 0x2001_0000);
    put(&mut bytes, table + 4, profile.start() + 0x141);
    bytes
}

#[test]
fn profiles_have_distinct_app_addresses_and_digest_the_whole_file() {
    assert_eq!(boot_crc(b"123456789"), 0x0376_e6e7);
    for p in [
        Profile::Rp2040,
        Profile::NiceNanoS140V6,
        Profile::NiceNanoS140V7,
    ] {
        let data = sample(p);
        let image = Image::parse(data.clone()).unwrap();
        assert_eq!(image.info().profile, p);
        assert_eq!(image.info().start_address, p.start());
        assert_eq!(image.info().payload_bytes, 768);
        assert_eq!(image.info().sha256, format!("{:x}", Sha256::digest(&data)));
    }
}

#[test]
fn rejects_truncation_extra_blocks_and_every_corrupt_header() {
    let good = sample(Profile::Rp2040);
    for n in 0..good.len() {
        assert!(Image::parse(good[..n].to_vec()).is_err());
    }
    for block in 0..3 {
        for offset in [0, 4, 8, 12, 16, 20, 24, 28, 508] {
            let mut bad = good.clone();
            bad[block * BLOCK + offset] ^= 1;
            assert!(Image::parse(bad).is_err());
        }
    }
    let mut bad = good.clone();
    bad.extend(&good[..BLOCK]);
    assert!(Image::parse(bad).is_err());
    assert!(Image::parse(vec![0; MAX_FILE + BLOCK]).is_err());
}

#[test]
fn rejects_overlaps_bootloader_updates_and_out_of_range_images() {
    let good = sample(Profile::NiceNanoS140V6);
    for (offset, value) in [
        (BLOCK + 12, 0x26000),
        (BLOCK + 12, 0xffff_ff00),
        (12, 0),
        (12, 0xf4000),
        (8, 0x2001),
        (8, 0x3000),
        (28, RP2040),
        (28, 0xd663823c),
    ] {
        let mut bad = good.clone();
        put(&mut bad, offset, value);
        assert!(Image::parse(bad).is_err());
    }
    let mut bad = good;
    bad.resize(((0xec000 - 0x26000) / 256 + 1) * BLOCK, 0);
    assert!(
        Image::parse(bad)
            .unwrap_err()
            .to_string()
            .contains("应用区")
    );
}

#[test]
fn rejects_corrupt_boot2_and_invalid_vector_tables() {
    let mut bad = sample(Profile::Rp2040);
    bad[46] ^= 1;
    assert!(Image::parse(bad).is_err());
    for (offset, value) in [
        (32, 0),
        (32, 0x2004_0004),
        (36, 0x26000),
        (36, 0x27001),
        (36, 0x26002),
    ] {
        let mut bad = sample(Profile::NiceNanoS140V6);
        put(&mut bad, offset, value);
        assert!(Image::parse(bad).is_err());
    }
}
