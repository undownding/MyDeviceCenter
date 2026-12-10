use super::*;
use mdc_core::{
    Gpu, Snapshot,
    board::{Channel, Sensors},
};

pub struct Metric(String, String, Option<f32>);

pub(super) const PREVIEW_HEIGHT: f32 = 96.;
const PREVIEW_GAP: f32 = 12.;
const BAR_GAP: f32 = 3.;
const BAR_HEIGHT: f32 = 4.;

struct HomeLayout {
    compact: bool,
    gap: f32,
    monitor_gap: f32,
    item_gap: f32,
    upper_height: f32,
    lower_height: f32,
}

impl HomeLayout {
    fn new(w: f32, h: f32) -> Self {
        let compact = w < 1000. || h < 732.;
        let gap = if compact { 20. } else { 28. };
        let monitor_gap = if compact { 15. } else { 21. };
        let item_gap = if compact { 6. } else { 8. };
        // The top two lists each start with two bars. Share the remaining
        // space in whole rows, giving an odd row to the upper lists.
        let previews = 32. + PREVIEW_GAP + PREVIEW_HEIGHT;
        let headings = 24. + 2. * (monitor_gap + 28.);
        let bars = 2. * (BAR_GAP + BAR_HEIGHT);
        let available = h - 32. - 2. * gap - previews - headings - bars;
        let pitch = 20. + item_gap;
        let rows = (available / pitch).floor().clamp(8., 20.);
        let lower = (rows / 2.).floor();
        Self {
            compact,
            gap,
            monitor_gap,
            item_gap,
            upper_height: (rows - lower) * pitch - item_gap + bars,
            lower_height: lower * pitch - item_gap,
        }
    }
}

fn reading(n: Option<f32>, unit: &str) -> String {
    let Some(v) = n.filter(|n| n.is_finite()) else {
        return "—".into();
    };
    let value = match unit {
        "V" => format!("{v:.3}"),
        "°C" => format!("{v:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
        "RPM" | "%" => format!("{:.0}", v.round()),
        _ => format!("{v:.0}"),
    };
    format!("{value} {unit}")
}

fn plain(name: impl Into<String>, n: Option<f32>, unit: &str) -> Metric {
    Metric(name.into(), reading(n, unit), None)
}

fn bar(name: &str, n: Option<f32>, unit: &str, max: f32) -> Metric {
    // Keep the track in the layout even before the first valid reading.
    let fraction = n
        .filter(|v| v.is_finite())
        .map_or(0., |v| (v / max).clamp(0., 1.));
    Metric(name.into(), reading(n, unit), Some(fraction))
}

fn percent(used: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| 100. * used as f32 / total as f32)
}

impl Telemetry {
    pub fn metrics(&self) -> [Vec<Metric>; 5] {
        metrics(self.sample.as_deref(), self.sensors(), self.system())
    }
}

// LHM identifiers end in /sensor-type/index. The device path distinguishes
// identical adapters, and only NVIDIA device zero overlaps the NVML sample.
fn gpu_path(c: &Channel) -> Option<&str> {
    c.id.starts_with("/gpu-")
        .then(|| c.id.rsplitn(3, '/').nth(2))
        .flatten()
}

// LHM can interleave P-cores and E-cores. Stable sorting keeps non-core
// readings in their original order ahead of the numbered cores.
fn core_sort_key(item: &Metric) -> Option<(u8, u32)> {
    let (kind, number) = item.0.split_once(" #")?;
    let group = match kind {
        "P-Core" => 0,
        "E-Core" => 1,
        "CPU Core" => 2,
        _ => return None,
    };
    Some((group, number.parse().ok()?))
}

fn metrics(
    sample: Option<&Snapshot>,
    sensors: Option<&Sensors>,
    system: Option<&mdc_core::probe::SystemInfo>,
) -> [Vec<Metric>; 5] {
    let channels = sensors.map_or(&[][..], |s| s.channels.as_slice());
    let board = || channels.iter().filter(|c| gpu_path(c).is_none());
    let bclk = |c: &Channel| {
        matches!(
            c.name.as_str(),
            "Bus Speed" | "Bus Clock" | "CPU BCLK" | "BCLK"
        )
    };
    let clocks = || board().filter(|c| c.unit == "MHz" && !bclk(c));
    let core_clocks = clocks().filter(|c| {
        ["P-Core #", "E-Core #", "CPU Core #"]
            .iter()
            .any(|prefix| c.name.starts_with(prefix))
    });
    let (sum, count) = core_clocks.fold((0., 0usize), |(sum, count), c| (sum + c.value, count + 1));
    let cpu_mhz = if count > 0 {
        Some(sum / count as f32)
    } else {
        sample
            .and_then(|s| s.cpu_max_reported_mhz)
            .map(|v| v as f32)
    };
    let core = board()
        .find(|c| c.unit == "C" && c.name == "CPU Core")
        .or_else(|| board().find(|c| c.unit == "C" && c.name == "Core Average"));
    let mut freq = vec![
        bar("CPU", cpu_mhz, "MHz", 6000.),
        bar(
            "CPU BCLK",
            board()
                .find(|c| c.unit == "MHz" && bclk(c))
                .map(|c| c.value)
                .or_else(|| system?.external_clock_mhz.map(|v| v as f32)),
            "MHz",
            100.,
        ),
    ];
    let mut temp = vec![
        bar("CPU", core.map(|c| c.value), "°C", 100.),
        bar(
            "CPU Package",
            sensors.and_then(|s| s.cpu_package_c),
            "°C",
            100.,
        ),
    ];
    let mut usage = vec![plain(
        "CPU (平均)",
        sample.map(|s| s.cpu_usage_percent),
        "%",
    )];
    let mut fans: Vec<_> = sensors
        .into_iter()
        .flat_map(Sensors::monitor_fans)
        .map(|c| plain(&c.name, Some(c.value), "RPM"))
        .collect();
    let mut volts: Vec<_> = board()
        .filter(|c| c.unit == "V")
        .map(|c| plain(&c.name, Some(c.value), "V"))
        .collect();
    volts.sort_by_key(core_sort_key);
    if fans.is_empty() {
        fans.push(plain("主板风扇", None, "RPM"));
    }
    if volts.is_empty() {
        volts.push(plain("主板电压", None, "V"));
    }

    let nvml = sample.and_then(|s| s.nvidia_gpu_0.as_ref().ok());
    let mut adapters = Vec::new();
    if nvml.is_some() {
        adapters.push("/gpu-nvidia/0");
    }
    for path in channels.iter().filter_map(gpu_path) {
        if !adapters.contains(&path) {
            adapters.push(path);
        }
    }
    if adapters.is_empty() {
        adapters.push("/gpu-nvidia/0");
    }
    for (index, path) in adapters.into_iter().enumerate() {
        let gpu = nvml.filter(|_| path == "/gpu-nvidia/0");
        let fallback = |field: fn(&Gpu) -> Option<u32>| gpu.and_then(field).map(|v| v as f32);
        let adapter = || channels.iter().filter(|c| gpu_path(c) == Some(path));
        let value = |name: &str, unit: &str| {
            adapter()
                .find(|c| c.name == name && c.unit == unit)
                .map(|c| c.value)
        };
        let label = if index == 0 {
            "GPU".to_owned()
        } else {
            format!("GPU #{index}")
        };
        let memory = value("GPU Memory", "MHz").or_else(|| fallback(|g| g.memory_clock_mhz));
        if index == 0 || memory.is_some() {
            freq.push(plain(format!("{label} Memory Clock"), memory, "MHz"));
        }
        freq.push(plain(
            format!("{label} Clock"),
            value("GPU Core", "MHz").or_else(|| fallback(|g| g.graphics_clock_mhz)),
            "MHz",
        ));
        temp.push(plain(
            &label,
            value("GPU Core", "C").or_else(|| fallback(|g| g.temperature_c)),
            "°C",
        ));
        let load = value("GPU Core", "%").or_else(|| fallback(|g| g.usage_percent));
        if load.is_none()
            && let Some(d3d) = value("D3D 3D", "%")
        {
            usage.push(plain(format!("{label} (3D)"), Some(d3d), "%"));
        } else {
            usage.push(plain(&label, load, "%"));
        }
        let mut has_fan = false;
        for c in adapter() {
            let name = c.name.replacen("GPU", &label, 1);
            match c.unit.as_str() {
                "C" if c.name != "GPU Core" => temp.push(plain(name, Some(c.value), "°C")),
                "MHz" if !matches!(c.name.as_str(), "GPU Core" | "GPU Memory") => {
                    freq.push(plain(name, Some(c.value), "MHz"))
                }
                "RPM" => {
                    fans.push(plain(name, Some(c.value), "RPM"));
                    has_fan = true;
                }
                "V" => volts.push(plain(name, Some(c.value), "V")),
                _ => {}
            }
        }
        if !has_fan && index == 0 {
            fans.push(plain("GPU Fan", fallback(|g| g.fan_0_rpm), "RPM"));
        }
    }
    fans.sort_by_key(|m| fan::display_order(&m.0));
    for prefix in ["P-Core", "E-Core"] {
        if let Some(max) = clocks()
            .filter(|c| c.name.starts_with(prefix))
            .map(|c| c.value)
            .reduce(f32::max)
        {
            freq.push(plain(format!("{prefix}s (Max)"), Some(max), "MHz"));
        }
    }
    freq.push(plain(
        "内存速率",
        system.and_then(|s| s.memory_mt_s).map(|v| v as f32),
        "MT/s",
    ));
    let clock_start = freq.len();
    freq.extend(clocks().map(|c| plain(&c.name, Some(c.value), "MHz")));
    freq[clock_start..].sort_by_key(core_sort_key);
    temp.extend(
        board()
            .filter(|c| c.unit == "C" && !core.is_some_and(|cpu| cpu.id == c.id))
            .map(|c| plain(&c.name, Some(c.value), "°C")),
    );
    // Present named readings before the board's unidentified auxiliary inputs.
    temp.sort_by_key(|item| item.0.starts_with("Temperature #"));
    volts.sort_by_key(|item| item.0.starts_with("Voltage #"));
    usage.push(plain(
        "内存",
        sample.and_then(|s| percent(s.memory.used_bytes, s.memory.total_bytes)),
        "%",
    ));
    if let Some(disks) = sample
        .and_then(|s| s.disks.as_ref().ok())
        .filter(|v| !v.is_empty())
    {
        for disk in disks {
            let mount = disk.mount.trim_end_matches(['/', '\\']);
            usage.push(plain(
                format!("磁盘 ({mount})"),
                percent(
                    disk.total_bytes.saturating_sub(disk.available_bytes),
                    disk.total_bytes,
                ),
                "%",
            ));
        }
    } else {
        usage.push(plain("磁盘", None, "%"));
    }
    [freq, temp, usage, fans, volts]
}

fn group(
    name: &'static str,
    items: Vec<Metric>,
    layout: &HomeLayout,
    height: f32,
    scroll: &gpui::ScrollHandle,
) -> Div {
    let compact = layout.compact;
    let gap = layout.item_gap;
    let panel = col().flex_1().min_w_0().gap(px(gap)).child(
        row()
            .justify_between()
            .child(
                label(name, if compact { 18. } else { 20. }, TEXT).font_weight(FontWeight::MEDIUM),
            )
            .child(icon("stripes", 24., LINE)),
    );
    let mut list = col()
        .id(name)
        .w_full()
        .h(px(height))
        .gap(px(gap))
        .overflow_y_scroll()
        .track_scroll(scroll);
    for Metric(name, val, fraction) in items {
        let size = if compact { 13. } else { 14. };
        let mut item = col().flex_none().gap(px(BAR_GAP)).child(
            row()
                .justify_between()
                .gap(px(6.))
                .child(label(name, size, MUTED).flex_1().min_w_0().truncate())
                .child(label(val, size, TEXT).flex_none()),
        );
        if let Some(f) = fraction {
            item = item.child(div().h(px(BAR_HEIGHT)).bg(rgb(LINE)).when(f > 0., |d| {
                d.child(div().h_full().w(relative(f)).bg(gradient(0x554bff, RED)))
            }));
        }
        list = list.child(item);
    }
    let scroll = scroll.clone();
    panel.child(
        div()
            .on_scroll_wheel(move |_, _, cx| {
                if scroll.max_offset().height > px(0.) {
                    cx.stop_propagation();
                }
            })
            .child(list),
    )
}

impl Desktop {
    pub fn board_art(&self, side: f32) -> AnyElement {
        let fallback = move || icon("board", side * 0.75, MUTED).into_any_element();
        match &self.board_image {
            Some(art) => img(art.for_size(side))
                .size(px(side))
                .object_fit(ObjectFit::Contain)
                .with_fallback(fallback)
                .into_any_element(),
            None => fallback(),
        }
    }

    pub fn home(&self, w: f32, h: f32, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let layout = HomeLayout::new(w, h);
        let compact = layout.compact;
        let gap = layout.gap;
        let stacked = w < 750.;
        let board_w = if stacked {
            (w - gap) / 2.
        } else {
            (w * 0.365).min(560.)
        };
        let small = w < 920.;
        let size = (h * 0.4).min(board_w - 6.).clamp(195., 400.);
        let cpu = d.sample.as_ref().map_or("正在读取 CPU", |s| &s.cpu_model);
        let memory = d.sample.as_ref().map_or_else(
            || "正在读取内存".to_owned(),
            |s| {
                format!(
                    "{:.1} GiB 系统内存",
                    s.memory.total_bytes as f64 / 1073741824.
                )
            },
        );
        let bios = d
            .system()
            .and_then(|s| s.bios.as_ref())
            .map_or(String::new(), |v| format!(" · BIOS {v}"));
        let board = col()
            .items_center()
            .justify_center()
            .w(px(board_w))
            .flex_none()
            .gap(px(6.))
            .child(
                row()
                    .size(px(size))
                    .justify_center()
                    .child(self.board_art(size)),
            )
            .child(
                bold(d.board_name().to_owned(), if compact { 16. } else { 18. })
                    .max_w_full()
                    .truncate(),
            )
            .child(label(cpu.to_owned(), 14., MUTED).max_w_full().truncate())
            .child(
                label(format!("{memory}{bios}"), 13., MUTED)
                    .max_w_full()
                    .truncate(),
            );
        let [freq, temp, usage, fan, volts] = d.metrics();
        let group_at = |index: usize, name, items, height| {
            group(name, items, &layout, height, &self.monitor_scroll[index])
        };
        let monitor = col()
            .flex_1()
            .min_w_0()
            .gap(px(layout.monitor_gap))
            .child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .child(heading("系统监控"))
                    .child(
                        label(
                            d.gpu()
                                .and_then(|g| g.name.clone())
                                .or_else(|| {
                                    d.sensors()?
                                        .channels
                                        .iter()
                                        .find(|c| gpu_path(c).is_some())
                                        .map(|c| c.chip.clone())
                                })
                                .unwrap_or("GPU 数据不可用".into()),
                            12.,
                            DIM,
                        )
                        .min_w_0()
                        .truncate(),
                    ),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(gap))
                    .child(group_at(0, "频率", freq, layout.upper_height))
                    .child(group_at(1, "温度", temp, layout.upper_height)),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(gap))
                    .child(group_at(2, "使用率", usage, layout.lower_height))
                    .child(
                        group_at(3, "风扇", fan, layout.lower_height)
                            .when(d.fan_headers().is_some(), |g| {
                                g.min_w(px(if compact { 180. } else { 196. }))
                            }),
                    )
                    .child(group_at(4, "电压", volts, layout.lower_height)),
            );
        let (show_cherry, show_logitech) = self
            .lights
            .display_peripherals(d.cherry_connected(), d.logitech_connected());
        let both_keyboards = show_cherry && show_logitech;
        let mini_w = if both_keyboards {
            if small { 56. } else { 84. }
        } else if small {
            79.
        } else {
            134.
        };
        let mut cards = row().gap(px(10.)).w_full();
        if show_cherry {
            cards = cards.child(
                tap("keyboard-link", cx, |s| s.page = Page::Keyboard)
                    .flex_1()
                    .min_w_0()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(0x18181a))
                    .h(px(PREVIEW_HEIGHT))
                    .justify_around()
                    .gap(px(6.))
                    .px(px(8.))
                    .child(self.mini_keyboard(mini_w, 0.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                bold(
                                    if both_keyboards {
                                        "CHERRY"
                                    } else {
                                        "CHERRY MX 1.1 TKL"
                                    },
                                    if small || both_keyboards { 12. } else { 14. },
                                )
                                .truncate(),
                            )
                            .child(
                                label(
                                    format!(
                                        "{} · {}",
                                        if d.cherry_connected() {
                                            "已连接"
                                        } else {
                                            "未连接"
                                        },
                                        if self.lights.sync[1] {
                                            "同步预览"
                                        } else {
                                            "独立预览"
                                        }
                                    ),
                                    12.,
                                    MUTED,
                                )
                                .truncate(),
                            ),
                    )
                    .child(icon("go", 13., DIM)),
            );
        }
        if show_logitech {
            cards = cards.child(
                tap("logitech-link", cx, |s| s.page = Page::Logitech)
                    .flex_1()
                    .min_w_0()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(0x18181a))
                    .h(px(PREVIEW_HEIGHT))
                    .justify_around()
                    .gap(px(6.))
                    .px(px(8.))
                    .child(self.mini_logitech_keyboard(mini_w, 0.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                bold(
                                    if both_keyboards {
                                        "PRO X RAPID"
                                    } else {
                                        "PRO X TKL RAPID"
                                    },
                                    if small || both_keyboards { 12. } else { 14. },
                                )
                                .truncate(),
                            )
                            .child(
                                label(
                                    format!(
                                        "{} · {}",
                                        if d.logitech_connected() {
                                            "已连接"
                                        } else {
                                            "未连接"
                                        },
                                        if self.lights.logitech_synced() {
                                            "同步预览"
                                        } else {
                                            "独立预览"
                                        }
                                    ),
                                    12.,
                                    MUTED,
                                )
                                .truncate(),
                            ),
                    )
                    .child(icon("go", 13., DIM)),
            );
        }
        let external = col()
            .w(px(board_w))
            .gap(px(PREVIEW_GAP))
            .flex_none()
            .child(row().justify_between().child(heading("外设")).child(link(
                "同步设备",
                cx,
                |s| s.page = Page::Sync,
            )))
            .child(cards);
        let modes = col()
            .flex_1()
            .gap(px(PREVIEW_GAP))
            .child(
                row()
                    .justify_between()
                    .child(heading("风扇模式"))
                    .child(link("调节曲线", cx, |s| s.page = Page::Fan)),
            )
            .child(self.presets(cx));
        let mut page = col().gap(px(gap)).child(
            row()
                .justify_between()
                .child(page_title("控制面板"))
                .children(self.service_setup_button(cx)),
        );
        if stacked {
            page = page
                .child(monitor)
                .child(modes)
                .child(row().gap(px(gap)).child(board).child(external));
        } else {
            page = page
                .child(row().gap(px(gap)).child(board).child(monitor))
                .child(
                    row()
                        .items_start()
                        .gap(px(gap))
                        .child(external)
                        .child(modes),
                );
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_fits_above_previews_in_whole_rows() {
        for (width, height, upper, lower) in [
            (980., 640., 4., 4.),
            (1280., 720., 6., 5.),
            (1440., 900., 8., 8.),
        ] {
            let h = height - TITLEBAR_HEIGHT - 2. * PAGE_PADDING_Y;
            let layout =
                HomeLayout::new(width - 176. - 2. * if width < 1200. { 24. } else { 32. }, h);
            let list = |rows: f32| rows * 20. + (rows - 1.) * layout.item_gap;
            assert_eq!(
                layout.upper_height,
                list(upper) + 2. * (BAR_GAP + BAR_HEIGHT)
            );
            assert_eq!(layout.lower_height, list(lower));
            let monitor = 24.
                + 2. * (layout.monitor_gap + 28. + layout.item_gap)
                + layout.upper_height
                + layout.lower_height;
            let previews = 32. + PREVIEW_GAP + PREVIEW_HEIGHT;
            assert!(32. + 2. * layout.gap + monitor + previews <= h);
        }
    }

    #[test]
    fn unloaded_cpu_readings_keep_their_bar_space() {
        let [freq, temp, ..] = metrics(None, None, None);
        for group in [freq, temp] {
            for item in &group[..2] {
                assert_eq!(item.1, "—");
                assert_eq!(item.2, Some(0.));
            }
            assert!(group[2..].iter().all(|item| item.2.is_none()));
        }
    }

    #[test]
    fn missing_is_not_zero() {
        assert_eq!(reading(None, "RPM"), "—");
        assert_eq!(reading(Some(0.), "RPM"), "0 RPM");
        assert_eq!(reading(Some(752.6), "RPM"), "753 RPM");
        assert_eq!(reading(Some(36.5), "%"), "37 %");
        assert_eq!(reading(Some(39.54), "°C"), "39.54 °C");
        assert_eq!(percent(0, 0), None);
    }

    #[test]
    fn legacy_service_fans_keep_their_rpm_under_the_header_name() {
        let mut sensors: Sensors = serde_json::from_value(serde_json::json!({
            "elevated": true, "motherboard": "ASUS TX GAMING B860M WIFI",
            "channels": [
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/4","name":"Fan #5","unit":"RPM","value":0},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/1","name":"CPU_FAN","unit":"RPM","value":941.42},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/0","name":"Fan #1","unit":"RPM","value":753.35},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/5","name":"Fan #6","unit":"RPM","value":0}
            ],
            "controls": [0, 1, 5]
        })).unwrap();
        let mut other: Sensors = serde_json::from_value(serde_json::json!({
            "elevated": true, "motherboard": "Other board", "channels": [&sensors.channels[0]]
        }))
        .unwrap();
        other.apply_fan_profile();
        let [_, _, _, unknown, _] = metrics(None, Some(&other), None);
        assert_eq!(unknown[0].0, "Fan #5");
        sensors.apply_fan_profile();
        let [_, _, _, fans, _] = metrics(None, Some(&sensors), None);
        assert_eq!(
            fans.iter()
                .map(|m| (m.0.as_str(), m.1.as_str()))
                .collect::<Vec<_>>(),
            [
                ("CPU Fan", "941 RPM"),
                ("CPU Optional Fan", "0 RPM"),
                ("GPU Fan", "—"),
                ("Chassis Fan 1", "753 RPM")
            ]
        );
        assert_eq!(sensors.controls, [0, 1]);
    }

    #[test]
    fn monitor_orders_cores_by_type_and_number_across_readings() {
        let mut sensors: Sensors = serde_json::from_value(serde_json::json!({
            "elevated": true, "motherboard": "ASUS", "channels": []
        }))
        .unwrap();
        for (i, name) in [
            "P-Core #6",
            "E-Core #10",
            "E-Core #9",
            "P-Core #7",
            "P-Core #2",
        ]
        .into_iter()
        .enumerate()
        {
            for (unit, value) in [("MHz", 4000. + i as f32), ("V", 1. + i as f32 / 100.)] {
                sensors.channels.push(Channel {
                    id: format!("/intelcpu/0/{unit}/{i}"),
                    chip: String::new(),
                    name: name.into(),
                    unit: unit.into(),
                    value,
                });
            }
        }
        let [freq, _, _, _, volts] = metrics(None, Some(&sensors), None);
        let expected = [
            "P-Core #2",
            "P-Core #6",
            "P-Core #7",
            "E-Core #9",
            "E-Core #10",
        ];
        for rows in [&freq[freq.len() - expected.len()..], &volts[..]] {
            assert_eq!(
                rows.iter().map(|m| m.0.as_str()).collect::<Vec<_>>(),
                expected
            );
        }
        assert_eq!(freq.last().unwrap().1, "4001 MHz");
        assert_eq!(volts.last().unwrap().1, "1.010 V");
    }

    #[test]
    fn monitor_groups_keep_extra_channels_and_limit_bars_to_cpu() {
        let mut sensors: Sensors = serde_json::from_value(serde_json::json!({
            "elevated": true, "motherboard": "ASUS", "cpu_package_c": 45, "channels": []
        }))
        .unwrap();
        for (id, name, unit, value) in [
            ("/intelcpu/0/clock/0", "Bus Speed", "MHz", 100.),
            ("/intelcpu/0/clock/1", "P-Core #1", "MHz", 4900.),
            ("/intelcpu/0/clock/2", "P-Core #2", "MHz", 5200.),
            ("/gpu-nvidia/0/clock/4", "GPU Memory", "MHz", 810.),
            ("/gpu-intel-integrated/0/clock/0", "GPU Core", "MHz", 550.),
            ("/gpu-intel-integrated/0/load/8", "D3D 3D", "%", 3.8),
            (
                "/gpu-nvidia/0/temperature/3",
                "GPU Memory Junction",
                "C",
                50.5,
            ),
            ("/lpc/chip/0/temperature/0", "CPU Core", "C", 34.),
            ("/lpc/chip/0/fan/6", "Fan #7", "RPM", 752.6),
            ("/gpu-nvidia/0/fan/1", "GPU Fan", "RPM", 0.),
            ("/lpc/chip/0/voltage/12", "Voltage #13", "V", 1.024),
        ] {
            sensors.channels.push(Channel {
                id: id.into(),
                chip: String::new(),
                name: name.into(),
                unit: unit.into(),
                value,
            });
        }
        let [freq, temp, usage, fans, volts] = metrics(None, Some(&sensors), None);
        for group in [&freq, &temp] {
            assert!(group[..2].iter().all(|m| m.2.is_some()));
            assert!(group[2..].iter().all(|m| m.2.is_none()));
        }
        assert!(
            freq.iter()
                .any(|m| m.0 == "P-Cores (Max)" && m.1 == "5200 MHz")
        );
        assert!(
            freq.iter()
                .any(|m| m.0 == "GPU #1 Clock" && m.1 == "550 MHz")
        );
        assert!(temp.iter().any(|m| m.1 == "50.5 °C"));
        assert!(usage.iter().any(|m| m.1 == "4 %"));
        assert_eq!(fans[0].1, "753 RPM");
        assert_eq!(fans[1].1, "0 RPM");
        assert_eq!(volts[0].1, "1.024 V");
    }
}
