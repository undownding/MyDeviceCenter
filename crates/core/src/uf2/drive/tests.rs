use super::*;
use crate::uf2::tests::sample;
use std::fs;

const RP: &str = "UF2 Bootloader v3.0\r\nModel: Raspberry Pi RP2\r\nBoard-ID: RPI-RP2\r\n";
const NICE: &str = "UF2 Bootloader 0.6.0\nModel: nice!nano\nBoard-ID: nRF52840-nicenano\nSoftDevice: S140 version 6.1.1\n";

fn volume() -> Volume {
    Volume {
        root: "simulated".into(),
        label: "RPI-RP2".into(),
        letter: 'Q',
        serial: 10,
    }
}

#[test]
fn no_default_when_boot_drives_are_missing_or_ambiguous() {
    assert!(Volume::require_one(std::iter::empty()).is_err());
    assert_eq!(
        Volume::require_one(std::iter::once(volume())).unwrap(),
        volume()
    );
    let other = Volume {
        letter: 'R',
        label: "NICENANO".into(),
        ..volume()
    };
    assert!(Volume::require_one([volume(), other].into_iter()).is_err());
}

#[test]
fn requires_matching_volume_label_model_board_and_softdevice() {
    assert_eq!(identify("RPI-RP2", RP), Some(Profile::Rp2040));
    assert_eq!(identify("NICENANO", NICE), Some(Profile::NiceNanoS140V6));
    let newer = NICE.replace("version 6.1.1", "7.3.0");
    assert_eq!(identify("NICENANO", &newer), Some(Profile::NiceNanoS140V7));
    assert_eq!(identify("NICENANO", RP), None);
    assert_eq!(identify("RPI-RP2", NICE), None);
    assert_eq!(
        identify("RPI-RP2", &format!("{RP}Board-ID: RPI-RP2\n")),
        None
    );
    assert_eq!(identify("NICENANO", &NICE.replace("S140", "S113")), None);
    assert_eq!(identify("NICENANO", &NICE.replace("6.1.1", "8.0.0")), None);
    assert_eq!(identify("NICENANO", &NICE.replace("6.1.1", "6.bad")), None);
    assert_eq!(
        identify("NICENANO", &NICE.replace("nice!nano", "Unknown")),
        None
    );
}

#[test]
fn changed_volume_profile_or_marker_never_opens_output() {
    let original = volume();
    let image = Image::parse(sample(Profile::Rp2040)).unwrap();
    for current in [
        Volume {
            serial: 42,
            ..volume()
        },
        Volume {
            root: "other".into(),
            ..volume()
        },
        Volume {
            letter: 'X',
            ..volume()
        },
    ] {
        assert!(checked_transfer(&image, &original, &current, RP, RP, || panic!()).is_err());
    }
    let other = Image::parse(sample(Profile::NiceNanoS140V6)).unwrap();
    assert!(checked_transfer(&other, &original, &original, RP, RP, || panic!()).is_err());
    assert!(checked_transfer(&image, &original, &original, RP, NICE, || panic!()).is_err());
}

#[test]
fn writes_only_reviewed_bytes_once_even_if_source_changes() {
    let dir = std::env::temp_dir().join(format!("mdc-uf2-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let source = dir.join("input.UF2");
    let output = dir.join("output.bin");
    let reviewed = sample(Profile::Rp2040);
    fs::write(&source, &reviewed).unwrap();
    let image = Image::load(&source).unwrap();
    fs::write(&source, b"changed").unwrap();
    let drive = volume();
    let transfer =
        || checked_transfer(&image, &drive, &drive, RP, RP, || File::create_new(&output));
    transfer().unwrap();
    assert!(transfer().is_err());
    assert_eq!(fs::read(&output).unwrap(), reviewed);
    assert!(Image::load(&output).is_err());
    fs::remove_file(source).unwrap();
    fs::remove_file(output).unwrap();
    fs::remove_dir(dir).unwrap();
}
