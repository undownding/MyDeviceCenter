//! The service passes this compiled catalog to the collector. Do not load write
//! permissions from the client, a user-writable file or the parent environment.
use super::Channel;
use serde::Serialize;

pub type FanHeaders = [Option<&'static str>];

#[derive(Serialize)]
pub struct FanProfile {
    pub(super) models: &'static [&'static str],
    pub(super) chip: &'static str,
    pub(super) device: &'static str,
    pub headers: &'static FanHeaders,
    pub(super) controls: &'static [u8],
    // For LHM mappings require named tachometer AND named control at runtime.
    pub(super) named: bool,
    #[serde(skip)]
    board_temp: Option<&'static str>,
    // Some chips report a full-scale Vcore together with all-zero RPMs on failure.
    pub(super) failed_vcore: Option<f32>,
}

// Keep the exact SMBIOS product for the desktop and the manufacturer-prefixed
// name reported by LHM. Never infer a mapping from a chipset or product prefix.
macro_rules! mapped {
    ($vendor:literal, [$($product:literal),+ $(,)?], $chip:literal, $path:literal, $temp:literal,
     [$($header:expr),+ $(,)?], [$($index:literal),* $(,)?]) => {
        FanProfile {
            models: &[$(concat!($vendor, " ", $product), $product),+],
            chip: $chip,
            device: concat!("/lpc/", $path, "/0"),
            headers: &[$($header),+],
            controls: &[$($index),*],
            named: true,
            board_temp: Some(concat!("/lpc/", $path, "/0/temperature/", $temp)),
            failed_vcore: None,
        }
    };
}

const CPU: Option<&str> = Some("CPU Fan");
const OPT: Option<&str> = Some("CPU Optional Fan");
const AIO: Option<&str> = Some("AIO Pump");
const C1: Option<&str> = Some("Chassis Fan #1");
const C2: Option<&str> = Some("Chassis Fan #2");
const C3: Option<&str> = Some("Chassis Fan #3");
const C4: Option<&str> = Some("Chassis Fan #4");
const C5: Option<&str> = Some("Chassis Fan #5");
const S1: Option<&str> = Some("System Fan #1");
const S2: Option<&str> = Some("System Fan #2");
const S3: Option<&str> = Some("System Fan #3");
const S4: Option<&str> = Some("System Fan #4");
const S5: Option<&str> = Some("System Fan #5");
const S6: Option<&str> = Some("System Fan #6");

// Indices are LHM slots, not firmware display order. See docs/asus-fan-mapping.md.
#[rustfmt::skip]
pub(super) const PROFILES: &[FanProfile] = &[
    FanProfile {
        named: false,
        board_temp: None,
        models: &["ASUS TX GAMING B860M WIFI", "TX GAMING B860M WIFI"],
        chip: "Nuvoton NCT6701D",
        device: "/lpc/nct6701d/0",
        headers: &[
            Some("Chassis Fan 1"),
            Some("CPU Fan"),
            Some("Chassis Fan 2"),
            Some("Chassis Fan 3"),
            None,
            Some("CPU Optional Fan"),
            Some("AIO Pump"),
        ],
        controls: &[0, 1, 2, 3, 6],
        failed_vcore: Some(2.04),
    },
    FanProfile {
        named: false,
        board_temp: None,
        models: &[
            "ASUS TUF GAMING B660M-PLUS WIFI D4",
            "TUF GAMING B660M-PLUS WIFI D4",
        ],
        chip: "Nuvoton NCT6798D",
        device: "/lpc/nct6798d/0",
        headers: &[
            Some("Chassis Fan 1"),
            Some("CPU Fan"),
            Some("CPU OPT Fan"),
            Some("Chassis Fan 2"),
            Some("Chassis Fan 3"),
            Some("AIO Pump"),
            None,
        ],
        controls: &[0, 1, 3, 4, 5],
        failed_vcore: None,
    },
    // LibreHardwareMonitor v0.9.6 SuperIOHardware.cs + Identification.cs.
    // Keep pumps, CPU_OPT, chipset and auxiliary channels out of presets.
    mapped!("ASUS", ["P8Z77-V"], "Nuvoton NCT6779D", "nct6779d", 2,
        [C1, CPU, C2, C3], [0,1,2,3]),
    mapped!("ASUS", ["Z170-A"], "Nuvoton NCT6793D", "nct6793d", 2,
        [Some("Chassis Fan 1"), CPU, Some("Chassis Fan 2"), Some("Chassis Fan 3"), Some("Chassis Fan 4"), Some("CPU Fan Optional")], [0,1,2,3,4]),
    mapped!("ASUS", ["ROG MAXIMUS X HERO (WI-FI AC)"], "Nuvoton NCT6793D", "nct6793d", 2,
        [Some("Chassis Fan 1"), CPU, Some("Chassis Fan 2"), Some("Chassis Fan 3"), AIO, Some("HAMP")], [0,1,2,3]),
    mapped!("ASUS", ["TUF GAMING X570-PLUS (WI-FI)"], "Nuvoton NCT6798D", "nct6798d", 2,
        [C1, CPU, C2, C3, Some("Chipset Fan"), AIO, OPT], [0,1,2,3]),
    mapped!("ASUS", ["TUF GAMING B760M-PLUS WIFI D4"], "Nuvoton NCT6798D", "nct6798d", 2,
        [Some("Chassis Fan 1"), CPU, OPT, Some("Chassis Fan 2"), Some("Chassis Fan 3"), AIO], [0,1,3,4]),
    mapped!("ASUS", ["ROG CROSSHAIR VIII HERO", "ROG CROSSHAIR VIII HERO (WI-FI)",
        "ROG CROSSHAIR VIII DARK HERO", "ROG CROSSHAIR VIII FORMULA"], "Nuvoton NCT6798D", "nct6798d", 2,
        [Some("Chassis Fan 1"), CPU, Some("Chassis Fan 2"), Some("Chassis Fan 3"), Some("High Amp Fan"), Some("Waterpump"), AIO], [0,1,2,3]),
    mapped!("ASUS", ["ROG MAXIMUS XII FORMULA", "ROG MAXIMUS Z690 FORMULA", "ROG MAXIMUS Z690 HERO"],
        "Nuvoton NCT6798D", "nct6798d", 2,
        [Some("Chassis Fan 1"), CPU, Some("Chassis Fan 2"), Some("Chassis Fan 3"), Some("Chassis Fan 4"), Some("Waterpump"), AIO], [0,1,2,3,4]),
    mapped!("ASUS", ["ROG MAXIMUS Z690 EXTREME GLACIAL"], "Nuvoton NCT6798D", "nct6798d", 2,
        [Some("Chassis Fan 1"), CPU, Some("Radiator Fan 1"), Some("Radiator Fan 2"), Some("Chassis Fan 2"), Some("Water Pump 1"), Some("Water Pump 2")], [0,1,2,3,4]),
    mapped!("ASUS", ["ROG MAXIMUS Z790 DARK HERO"], "Nuvoton NCT6798D", "nct6798d", 2,
        [C1, CPU, C2, C3, C4, Some("Water Pump"), AIO], [0,1,2,3,4]),
    mapped!("ASUS", ["ROG STRIX B760-I GAMING WIFI"], "Nuvoton NCT6798D", "nct6798d", 2,
        [Some("Chassis Fan"), CPU, None, None, None, AIO], [0,1]),
    mapped!("ASUS", ["ROG STRIX Z790-E GAMING WIFI II"], "Nuvoton NCT6798D", "nct6798d", 2,
        [C1, CPU, C2, C3, C4, C5, AIO], [0,1,2,3,4,5]),
    mapped!("ASUS", ["ProArt B760-CREATOR D4"], "Nuvoton NCT6798D", "nct6798d", 2,
        [C1, CPU, C2, C3, C4, OPT, AIO], [0,1,2,3,4]),
    mapped!("ASUS", ["PRIME B650-PLUS"], "Nuvoton NCT6799D", "nct6799d", 2,
        [C1, CPU, C2, C3, OPT, AIO], [0,1,2,3]),
    mapped!("ASUS", ["ROG STRIX X870E-E GAMING WIFI", "ROG STRIX B850-E GAMING WIFI"],
        "Nuvoton NCT6701D", "nct6701d", 2, [C1, CPU, C2, C3, C4, C5, AIO], [0,1,2,3,4,5]),
    mapped!("ASUS", ["PRIME X870-P"], "Nuvoton NCT6701D", "nct6701d", 2,
        [C1, CPU, C2, C3, Some("CPU_OPT"), C4, AIO], [0,1,2,3,5]),
    mapped!("ASUS", ["ROG STRIX X870-I GAMING WIFI"], "Nuvoton NCT6701D", "nct6701d", 2,
        [Some("Chassis"), Some("CPU"), None, None, None, Some("Chipset / Disk"), AIO], [0,1]),
    mapped!("ASUS", ["ROG CROSSHAIR X870E HERO"], "Nuvoton NCT6701D", "nct6701d", 2,
        [C1, CPU, C2, C3, C4, Some("Water Pump"), AIO], [0,1,2,3,4]),
    mapped!("ASUS", ["ROG CROSSHAIR X870E APEX"], "Nuvoton NCT6701D", "nct6701d", 2,
        [C1, CPU, C2, Some("Extra Flow Fan"), None, Some("Water Pump"), AIO], [0,1,2]),
    mapped!("ASUS", ["ROG STRIX B850-I GAMING WIFI"], "Nuvoton NCT6701D", "nct6701d", 2,
        [Some("Chassis Fan"), CPU, None, None, None, Some("Extra Flow Fan"), AIO], [0,1]),
    mapped!("ASUS", ["TUF GAMING B850M-PLUS II"], "Nuvoton NCT6701D", "nct6701d", 2,
        [C1, CPU, C2, C3, OPT, AIO], [0,1,2,3]),
    mapped!("ASRock", ["B650M-C", "B650M-CW", "B650M-CX", "B650M-CWX"], "Nuvoton NCT6799D", "nct6799d", 2,
        [Some("CPU Fan #2"), Some("CPU Fan #1"), None, C1, C2, None, C3], [1,3,4,6]),
    mapped!("ASRock", ["B850M Steel Legend WiFi"], "Nuvoton NCT6799D", "nct6799d", 2,
        [Some("CPU Fan #2 / Pump"), Some("CPU Fan #1"), None, C1, C2, None, C3], [1,3,4,6]),
    mapped!("ASRock", ["X870E Taichi", "X870E Taichi Lite"], "Nuvoton NCT6799D", "nct6799d", 2,
        [C1, Some("CPU Fan #1"), Some("CPU Fan #2"), AIO, C2], [0,1,4]),
    mapped!("ASRock", ["X870E Nova WiFi"], "Nuvoton NCT6796D-S", "nct6796ds", 1,
        [C1, Some("CPU Fan #1"), Some("CPU Fan #2"), AIO, Some("Water Pump"), C2, C3], [0,1,5,6]),
    mapped!("Gigabyte", ["H81M-HD3"], "ITE IT8620E", "it8620e", 0,
        [CPU, Some("System Fan")], [0,1]),
    mapped!("Gigabyte", ["H97-D3H-CF"], "ITE IT8620E", "it8620e", 0,
        [CPU, OPT, S2, S3, S1], [0,2,3,4]),
    mapped!("Gigabyte", ["Z170N-WIFI-CF"], "ITE IT8628E", "it8628e", 0,
        [CPU, Some("System Fan")], [0,1]),
    mapped!("Gigabyte", ["B450M GAMING", "B450M GAMING-CF", "B450M AORUS M", "B450M AORUS M-CF"],
        "ITE IT8686E", "it8686e", 0, [CPU, S1, S2], [0,1,2]),
    mapped!("Gigabyte", ["B450M DS3H", "B450M DS3H WIFI", "B450M DS3H-CF", "B450M DS3H WIFI-CF",
        "B450M DS3H V2", "B450M DS3H V2-CF", "B450M S2H", "B450M S2H V2", "B450M S2H-CF",
        "B450M S2H V2-CF", "B450M H", "B450M H-CF", "B450M K", "B450M K-CF", "A320M-S2H-CF", "B360M H"],
        "ITE IT8686E", "it8686e", 0, [CPU, Some("System Fan")], [0,1]),
    mapped!("Gigabyte", ["B560M AORUS ELITE", "B560M AORUS PRO", "B560M AORUS PRO AX",
        "B560I AORUS PRO AX", "B650 EAGLE AX"], "ITE IT8689E", "it8689e", 0,
        [CPU, S1, S2, S3, OPT], [0,1,2,3]),
    mapped!("Gigabyte", ["B650 AORUS ELITE", "B650 AORUS ELITE AX", "B650 AORUS ELITE V2",
        "B650 AORUS ELITE AX V2", "B650 AORUS ELITE AX ICE", "B650 GAMING X AX", "B650E AORUS ELITE AX ICE",
        "B650M AORUS PRO", "B650M AORUS PRO AX", "B650M AORUS ELITE", "B650M AORUS ELITE AX"],
        "ITE IT8689E", "it8689e", 0, [CPU, S1, S2, S3, Some("System Fan #4 / Pump"), OPT], [0,1,2,3]),
    mapped!("Gigabyte", ["B650I AX"], "ITE IT8689E", "it8689e", 0,
        [CPU, S1, S2], [0,1,2]),
    mapped!("Gigabyte", ["B360 AORUS GAMING 3 WIFI-CF", "X570 AORUS MASTER", "X570 AORUS ULTRA",
        "X570 AORUS PRO", "X570 GAMING X"], "ITE IT8688E", "it8688e", 0,
        [CPU, S1, S2, Some("PCH Fan"), OPT], [0,1,2]),
    mapped!("Gigabyte", ["Z390 M GAMING-CF", "Z390 AORUS ULTRA", "Z390 UD"], "ITE IT8688E", "it8688e", 0,
        [CPU, S1, S2, S3], [0,1,2,3]),
    mapped!("Gigabyte", ["Z790 UD", "Z790 UD AC", "Z790 AORUS PRO X", "Z790 AORUS PRO X WIFI7",
        "Z690 AORUS PRO", "Z690 AORUS ULTRA", "Z690 AORUS MASTER"], "ITE IT8689E", "it8689e", 0,
        [CPU, S1, S2, Some("System Fan #3 / Pump"), OPT], [0,1,2]),
    mapped!("Gigabyte", ["Z790 GAMING X", "Z790 GAMING X AX"], "ITE IT8689E", "it8689e", 0,
        [CPU, S1, S2, S3, Some("System Fan #4 / Pump"), OPT], [0,1,2,3]),
    mapped!("Gigabyte", ["X670E AORUS XTREME"], "ITE IT8689E", "it8689e", 0,
        [CPU, S1, S2, S3, OPT], [0,1,2,3]),
    mapped!("Gigabyte", ["X870 AORUS ELITE WIFI7", "X870 AORUS ELITE WIFI7 ICE", "X870E AORUS PRO",
        "X870E AORUS PRO ICE", "X870E AORUS XTREME AI TOP"], "ITE IT8696E", "it8696e", 0,
        [CPU, S1, S2, S3, OPT], [0,1,2,3]),
    mapped!("Biostar", ["B660GTN"], "ITE IT8613E", "it8613e", 0,
        [None, CPU, OPT, None, Some("System Fan")], [1,4]),
    mapped!("Biostar", ["X670E VALKYRIE"], "ITE IT8625E", "it8625e", 2, [CPU, OPT], [0]),
    mapped!("MSI", ["B360M PRO-VDH (MS-7B24)"], "Nuvoton NCT6797D", "nct6797d", 2,
        [None, CPU, S1, S2], [1,2,3]),
    mapped!("MSI", ["B450-A PRO (MS-7B86)"], "Nuvoton NCT6797D", "nct6797d", 2,
        [Some("Pump Fan"), CPU, S1, S2, S3, S4], [1,2,3,4,5]),
    mapped!("MSI", ["Z270 PC MATE", "Z270 PC MATE (MS-7A72)"], "Nuvoton NCT6795D", "nct6795d", 2,
        [Some("Pump Fan"), CPU, S1, S2, S3, S4], [1,2,3,4,5]),
    mapped!("MSI", ["MPG Z390 GAMING EDGE AC (MS-7B17)"], "Nuvoton NCT6797D", "nct6797d", 2,
        [Some("Pump Fan"), CPU, S2, S4, S3, S1, S5], [1,2,3,4,5,6]),
    // v0.9.6 Nct677X.RestoreDefaultFanControl cannot restore the original
    // mode bit for 6687D/DR. DR system channels also overwrite seven points
    // but save only the first one. Keep these profiles telemetry-only.
    mapped!("MSI", ["B650M GAMING PLUS WIFI (MS-7E24)"], "Nuvoton NCT6687D", "nct6687d", 1,
        [CPU, Some("CPU Pump Fan"), S1, S2, S3], []),
    mapped!("MSI", ["B550-A PRO (MS-7C56)", "PRO B550-VC (MS-7C56)"],
        "Nuvoton NCT6687D", "nct6687d", 1,
        [CPU, Some("Pump Fan"), S1, S2, S3, S4, S5, S6], []),
    mapped!("MSI", ["MAG X870E TOMAHAWK WIFI (MS-7E59)", "MAG X870E TOMAHAWK MAX WIFI PZ (MS-7E84)",
        "MPG X870E EDGE TI WIFI (MS-7E59)", "MEG X870E ACE MAX (MS-7E85)",
        "MEG Z890 ACE (MS-7E22)", "MEG Z890 UNIFY-X (MS-7E20)", "MAG Z890 TOMAHAWK WIFI (MS-7E32)",
        "MPG Z890 CARBON WIFI (MS-7E17)", "MPG Z890 EDGE TI WIFI (MS-7E19)", "MPG Z890I EDGE TI WIFI (MS-7E33)",
        "PRO Z890-P WIFI (MS-7E34)", "PRO Z890-A WIFI (MS-7E32)", "PRO Z890-S WIFI (MS-7E54)",
        "Z890 GAMING PLUS WIFI (MS-7E34)", "PRO Z890-S WIFI PZ (MS-7E58)"],
        "Nuvoton NCT6687D-R", "nct6687dr", 1,
        [CPU, Some("Pump Fan #1"), Some("Chipset Fan"), Some("EZ-Connect Fan"), None,None,None,None,None,None,S1,S2,S3,S4,S5,S6],
        []),
];

pub fn fan_profile(board: &str) -> Option<&'static FanProfile> {
    PROFILES.iter().find(|p| {
        p.models
            .iter()
            .any(|m| board.trim().eq_ignore_ascii_case(m))
    })
}

pub fn fan_headers(board: &str) -> Option<&'static FanHeaders> {
    Some(fan_profile(board)?.headers)
}

impl FanProfile {
    pub(super) fn motherboard_temp(&self) -> Option<&'static str> {
        if self.named {
            return self.board_temp;
        }
        // Keep temperature lookup separate from profile construction so the
        // TUF board profile and fan-feature PRs can merge in either order.
        // Match the reviewed model, chip and device together; temperature #2
        // is not a generic motherboard sensor on every Nuvoton board.
        match (self.chip, self.device) {
            ("Nuvoton NCT6701D", "/lpc/nct6701d/0")
                if self.models.contains(&"ASUS TX GAMING B860M WIFI") =>
            {
                Some("/lpc/nct6701d/0/temperature/2")
            }
            ("Nuvoton NCT6798D", "/lpc/nct6798d/0")
                if self.models.contains(&"ASUS TUF GAMING B660M-PLUS WIFI D4") =>
            {
                Some("/lpc/nct6798d/0/temperature/2")
            }
            _ => None,
        }
    }

    pub fn fan_index(&self, c: &Channel) -> Option<usize> {
        if c.unit != "RPM" || c.chip != self.chip {
            return None;
        }
        let suffix = c.id.strip_prefix(self.device)?.strip_prefix("/fan/")?;
        if !suffix.as_bytes().iter().all(u8::is_ascii_digit)
            || (suffix.len() > 1 && suffix.starts_with('0'))
        {
            return None;
        }
        let i = suffix.parse::<usize>().ok()?;
        let name = self.headers.get(i)?;
        (!self.named || name.is_some_and(|n| n.eq_ignore_ascii_case(&c.name))).then_some(i)
    }
    pub fn allows(&self, i: u8) -> bool {
        self.controls.contains(&i) && matches!(self.headers.get(i as usize), Some(Some(_)))
    }
    pub fn monitor_only(&self) -> bool {
        self.controls.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motherboard_temperature_requires_the_reviewed_model_chip_and_device() {
        let tx = fan_profile("TX GAMING B860M WIFI").unwrap();
        assert_eq!(tx.motherboard_temp(), Some("/lpc/nct6701d/0/temperature/2"));
        // Exercise the companion TUF profile without adding its control
        // permissions to this independent fan-feature branch.
        let mut tuf = FanProfile {
            named: false,
            board_temp: None,
            models: &["ASUS TUF GAMING B660M-PLUS WIFI D4"],
            chip: "Nuvoton NCT6798D",
            device: "/lpc/nct6798d/0",
            headers: &[],
            controls: &[],
            failed_vcore: None,
        };
        assert_eq!(
            tuf.motherboard_temp(),
            Some("/lpc/nct6798d/0/temperature/2")
        );
        tuf.models = &["Other board"];
        assert_eq!(tuf.motherboard_temp(), None);
        tuf.models = &["ASUS TUF GAMING B660M-PLUS WIFI D4"];
        tuf.chip = "Nuvoton NCT6701D";
        assert_eq!(tuf.motherboard_temp(), None);
        tuf.chip = "Nuvoton NCT6798D";
        tuf.device = "/lpc/nct6798d/1";
        assert_eq!(tuf.motherboard_temp(), None);
    }

    #[test]
    fn catalog_is_unambiguous_and_only_names_real_controls() {
        let mut names = std::collections::HashSet::new();
        // This catalog is passed to Windows PowerShell in a single env var.
        assert!(serde_json::to_string(PROFILES).unwrap().len() < 32767);
        for p in PROFILES {
            assert!(!p.models.is_empty() && !p.headers.is_empty() && p.headers.len() <= 255);
            for model in p.models {
                assert!(
                    !model.is_empty()
                        && model.is_ascii()
                        && names.insert(model.to_ascii_lowercase())
                );
            }
            assert!(p.controls.iter().all(|&i| i != 255 && p.allows(i)));
            if p.named {
                assert!(p.controls.iter().all(|&i| {
                    let header = p.headers[i as usize].unwrap().to_ascii_lowercase();
                    !["pump", "opt", "chipset", "pch"]
                        .iter()
                        .any(|n| header.contains(n))
                }));
            }
            if p.device.starts_with("/lpc/nct6687") {
                assert!(p.monitor_only());
            }
        }
    }
}
