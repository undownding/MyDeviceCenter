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
    // Some chips report a full-scale Vcore together with all-zero RPMs on failure.
    pub(super) failed_vcore: Option<f32>,
}

// Indices are LHM slots, not firmware display order. See docs/asus-fan-mapping.md.
pub(super) const PROFILES: &[FanProfile] = &[
    FanProfile {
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
        (i < self.headers.len()).then_some(i)
    }
    pub(super) fn allows(&self, i: u8) -> bool {
        self.controls.contains(&i) && matches!(self.headers.get(i as usize), Some(Some(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_is_unambiguous_and_only_names_real_controls() {
        let mut names = std::collections::HashSet::new();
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
        }
    }
}
