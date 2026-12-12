//! Confirmed stm32-dfu definitions only. Keys are exact application IDs, never
//! the shared STM32 ROM VID:PID. See docs/hardware-controls.md for upstream pins.
use super::{Chip, Model};
use Chip::*;

// qmk/qmk_firmware 261e936c, keyboards/keychron. Q4 ANSI revisions share
// one PID and Q11 is split, so neither is included in the single-board flow.
const KEYCHRON: &[(u16, &str)] = &[
    (0x0106, "Keychron Q1 V2 ANSI"),
    (0x0107, "Keychron Q1 V2 ANSI 旋钮"),
    (0x0108, "Keychron Q1 V2 ISO"),
    (0x0109, "Keychron Q1 V2 ISO 旋钮"),
    (0x010a, "Keychron Q1 V2 JIS"),
    (0x010b, "Keychron Q1 V2 JIS 旋钮"),
    (0x0110, "Keychron Q2 ANSI"),
    (0x0111, "Keychron Q2 ANSI 旋钮"),
    (0x0112, "Keychron Q2 ISO"),
    (0x0113, "Keychron Q2 ISO 旋钮"),
    (0x0114, "Keychron Q2 JIS"),
    (0x0115, "Keychron Q2 JIS 旋钮"),
    (0x0120, "Keychron Q3 ANSI"),
    (0x0121, "Keychron Q3 ANSI 旋钮"),
    (0x0122, "Keychron Q3 ISO"),
    (0x0123, "Keychron Q3 ISO 旋钮"),
    (0x0124, "Keychron Q3 JIS"),
    (0x0125, "Keychron Q3 JIS 旋钮"),
    (0x0130, "Keychron Q0 标准版"),
    (0x0131, "Keychron Q0 Plus"),
    (0x0142, "Keychron Q4 ISO"),
    (0x0150, "Keychron Q5 ANSI"),
    (0x0151, "Keychron Q5 ANSI 旋钮"),
    (0x0152, "Keychron Q5 ISO"),
    (0x0153, "Keychron Q5 ISO 旋钮"),
    (0x0160, "Keychron Q6 ANSI"),
    (0x0161, "Keychron Q6 ANSI 旋钮"),
    (0x0162, "Keychron Q6 ISO"),
    (0x0163, "Keychron Q6 ISO 旋钮"),
    (0x0170, "Keychron Q7 ANSI"),
    (0x0172, "Keychron Q7 ISO"),
    (0x0180, "Keychron Q8 ANSI"),
    (0x0181, "Keychron Q8 ANSI 旋钮"),
    (0x0182, "Keychron Q8 ISO"),
    (0x0183, "Keychron Q8 ISO 旋钮"),
    (0x0190, "Keychron Q9 ANSI"),
    (0x0191, "Keychron Q9 ANSI 旋钮"),
    (0x0192, "Keychron Q9 ISO"),
    (0x0193, "Keychron Q9 ISO 旋钮"),
    (0x01a1, "Keychron Q10 ANSI 旋钮"),
    (0x01a3, "Keychron Q10 ISO 旋钮"),
    (0x01b1, "Keychron Q65 ANSI 旋钮"),
    (0x01c0, "Keychron Q60 ANSI"),
    (0x01d1, "Keychron Q12 ANSI 旋钮"),
    (0x01d3, "Keychron Q12 ISO 旋钮"),
    (0x0310, "Keychron V1 ANSI"),
    (0x0311, "Keychron V1 ANSI 旋钮"),
    (0x0312, "Keychron V1 ISO"),
    (0x0313, "Keychron V1 ISO 旋钮"),
    (0x0314, "Keychron V1 JIS"),
    (0x0315, "Keychron V1 JIS 旋钮"),
    (0x0320, "Keychron V2 ANSI"),
    (0x0321, "Keychron V2 ANSI 旋钮"),
    (0x0322, "Keychron V2 ISO"),
    (0x0323, "Keychron V2 ISO 旋钮"),
    (0x0324, "Keychron V2 JIS"),
    (0x0325, "Keychron V2 JIS 旋钮"),
    (0x0330, "Keychron V3 ANSI"),
    (0x0331, "Keychron V3 ANSI 旋钮"),
    (0x0332, "Keychron V3 ISO"),
    (0x0333, "Keychron V3 ISO 旋钮"),
    (0x0334, "Keychron V3 JIS"),
    (0x0335, "Keychron V3 JIS 旋钮"),
    (0x0340, "Keychron V4 ANSI"),
    (0x0342, "Keychron V4 ISO"),
    (0x0350, "Keychron V5 ANSI"),
    (0x0351, "Keychron V5 ANSI 旋钮"),
    (0x0352, "Keychron V5 ISO"),
    (0x0353, "Keychron V5 ISO 旋钮"),
    (0x0360, "Keychron V6 ANSI"),
    (0x0361, "Keychron V6 ANSI 旋钮"),
    (0x0362, "Keychron V6 ISO"),
    (0x0363, "Keychron V6 ISO 旋钮"),
    (0x0370, "Keychron V7 ANSI"),
    (0x0372, "Keychron V7 ISO"),
    (0x0380, "Keychron V8 ANSI"),
    (0x0381, "Keychron V8 ANSI 旋钮"),
    (0x0382, "Keychron V8 ISO"),
    (0x0383, "Keychron V8 ISO 旋钮"),
    (0x03a1, "Keychron V10 ANSI 旋钮"),
    (0x03a3, "Keychron V10 ISO 旋钮"),
];

// nuphy-src/qmk_firmware f1856912, plus the three Air V2 IDs observed in
// ablasik/nuphy-qmk v1.2.6. Both IDs must still match for each installation.
const NUPHY: &[(u16, &str)] = &[
    (0x3255, "NuPhy Air60 V2"),
    (0x3254, "NuPhy Air60 V2"),
    (0x3246, "NuPhy Air75 V2"),
    (0x3245, "NuPhy Air75 V2"),
    (0x3266, "NuPhy Air96 V2"),
    (0x3265, "NuPhy Air96 V2"),
    (0x3275, "NuPhy Gem80"),
    (0x3315, "NuPhy Halo65 V2"),
    (0x32f5, "NuPhy Halo75 V2"),
    (0x3302, "NuPhy Halo96 V2"),
    (0x32d5, "NuPhy Kick75"),
];

pub fn models() -> impl Iterator<Item = Model> {
    let group = |vid, chip, names: &'static [(u16, &'static str)]| {
        names.iter().map(move |&(pid, name)| Model {
            name,
            vid,
            pid,
            chip,
            product: None,
        })
    };
    group(0x3434, STM32L432, KEYCHRON)
        .chain(group(0x19f5, STM32F072, NUPHY))
        .chain(group(0x359b, STM32F303, &[(1, "Drop SENSE75")]))
        .chain(
            [
                ("Glorious GMMK Pro Rev1 ANSI", "GMMK Pro ANSI"),
                ("Glorious GMMK Pro Rev1 ISO", "GMMK Pro ISO"),
            ]
            .map(|(name, product)| Model {
                name,
                vid: 0x320f,
                pid: 0x5044,
                chip: STM32F303,
                product: Some(product),
            }),
        )
}
