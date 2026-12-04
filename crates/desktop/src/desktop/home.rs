use super::*;

pub struct Metric(&'static str, String, Option<f32>);

fn reading(n: Option<f32>, unit: &str) -> String {
    n.filter(|n| n.is_finite()).map_or("—".into(), |v| {
        let value = if unit == "V" {
            format!("{v:.3}")
        } else if v.fract() == 0. {
            format!("{v:.0}")
        } else {
            format!("{v:.1}")
        };
        format!("{value} {unit}")
    })
}
fn percent(used: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| 100. * used as f32 / total as f32)
}

impl Telemetry {
    pub fn metrics(&self) -> [Vec<Metric>; 5] {
        let s = self.sample.as_ref();
        let gpu = self.gpu();
        let disk = s.and_then(|s| s.disks.as_ref().ok()).and_then(|v| {
            v.iter()
                .find(|d| d.mount.to_ascii_uppercase().starts_with("C:"))
        });
        let by_name = |name: &str, unit: &str| {
            self.sensors()?
                .channels
                .iter()
                .find(|c| c.name == name && c.unit == unit)
                .map(|c| c.value)
        };
        let bar = |name, n: Option<f32>, unit, max| {
            Metric(
                name,
                reading(n, unit),
                Some((n.unwrap_or_default() / max as f32).clamp(0., 1.)),
            )
        };
        let plain = |name, n, unit| Metric(name, reading(n, unit), None);
        [
            vec![
                bar(
                    "CPU",
                    s.and_then(|s| s.cpu_max_reported_mhz).map(|v| v as f32),
                    "MHz",
                    6000,
                ),
                bar(
                    "GPU",
                    gpu.and_then(|g| g.graphics_clock_mhz).map(|v| v as f32),
                    "MHz",
                    3200,
                ),
                bar(
                    "内存",
                    self.system().and_then(|s| s.memory_mt_s).map(|v| v as f32),
                    "MT/s",
                    8000,
                ),
            ],
            vec![
                bar("CPU Core", by_name("CPU Core", "C"), "°C", 100),
                bar(
                    "CPU Package",
                    self.sensors().and_then(|s| s.cpu_package_c),
                    "°C",
                    100,
                ),
                bar(
                    "GPU",
                    gpu.and_then(|g| g.temperature_c).map(|v| v as f32),
                    "°C",
                    100,
                ),
            ],
            vec![
                plain("CPU", s.map(|s| s.cpu_usage_percent), "%"),
                plain(
                    "GPU",
                    gpu.and_then(|g| g.usage_percent).map(|v| v as f32),
                    "%",
                ),
                plain(
                    "内存",
                    s.and_then(|s| percent(s.memory.used_bytes, s.memory.total_bytes)),
                    "%",
                ),
                plain(
                    "磁盘 (C:)",
                    disk.and_then(|d| {
                        percent(
                            d.total_bytes.saturating_sub(d.available_bytes),
                            d.total_bytes,
                        )
                    }),
                    "%",
                ),
            ],
            vec![
                plain("Fan #1", self.rpm(0), "RPM"),
                plain("Fan #2", self.rpm(1), "RPM"),
                plain("Fan #3", self.rpm(2), "RPM"),
                plain(
                    "GPU Fan",
                    gpu.and_then(|g| g.fan_0_rpm).map(|v| v as f32),
                    "RPM",
                ),
            ],
            ["Vcore", "AVCC", "+3.3V", "+3V Standby"]
                .into_iter()
                .map(|name| plain(name, by_name(name, "V"), "V"))
                .collect(),
        ]
    }
}

fn group(name: &'static str, items: Vec<Metric>, compact: bool) -> Div {
    let mut panel = col()
        .flex_1()
        .min_w_0()
        .gap(px(if compact { 9. } else { 14. }))
        .child(
            row()
                .justify_between()
                .child(bold(name, if compact { 20. } else { 24. }))
                .child(icon("stripes", 31., LINE)),
        );
    for Metric(name, val, fraction) in items {
        let mut item = col().gap(px(5.)).child(
            row()
                .justify_between()
                .child(label(name, if compact { 12. } else { 14. }, MUTED))
                .child(label(val, if compact { 12. } else { 14. }, TEXT)),
        );
        if let Some(f) = fraction {
            item = item.child(div().h(px(4.)).bg(rgb(LINE)).when(f > 0., |d| {
                d.child(div().h_full().w(relative(f)).bg(gradient(0x554bff, RED)))
            }));
        }
        panel = panel.child(item);
    }
    panel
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
        let compact = w < 1000. || h < 780.;
        let board_w = (w * 0.365).min(560.);
        let small = w < 920.;
        let gap = if compact { 21. } else { 38. };
        let size = (h * 0.38).min(board_w - 6.).clamp(195., 400.);
        let cpu = d.sample.as_ref().map_or("正在读取 CPU", |s| &s.cpu_model);
        let memory = d.sample.as_ref().map_or(String::new(), |s| {
            format!(
                "{:.1} GiB 系统内存",
                s.memory.total_bytes as f64 / 1073741824.
            )
        });
        let bios = d
            .system()
            .and_then(|s| s.bios.as_ref())
            .map_or(String::new(), |v| format!("  ·  BIOS {v}"));
        let board = col()
            .items_center()
            .justify_center()
            .w(px(board_w))
            .flex_none()
            .gap(px(6.))
            .child(self.board_art(size))
            .child(bold(
                d.board_name().to_owned(),
                if compact { 18. } else { 21. },
            ))
            .child(label(cpu.to_owned(), 14., MUTED))
            .child(label(format!("{memory}{bios}"), 13., MUTED));
        let [freq, temp, usage, fan, volts] = d.metrics();
        let monitor = col()
            .flex_1()
            .min_w_0()
            .gap(px(if compact { 19. } else { 29. }))
            .child(
                row()
                    .justify_between()
                    .child(heading("系统监控"))
                    .child(label(
                        d.gpu()
                            .and_then(|g| g.name.clone())
                            .unwrap_or("NVIDIA 数据不可用".into()),
                        12.,
                        DIM,
                    )),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(gap))
                    .child(group("频率", freq, compact))
                    .child(group("温度", temp, compact)),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(gap))
                    .child(group("使用率", usage, compact))
                    .child(group("风扇", fan, compact))
                    .child(group("电压", volts, compact)),
            );
        let external = col()
            .w(px(board_w))
            .gap(px(12.))
            .flex_none()
            .child(row().justify_between().child(heading("外设")).child(link(
                "同步设备",
                cx,
                |s| s.page = Page::Sync,
            )))
            .child(
                tap("keyboard-link", cx, |s| s.page = Page::Keyboard)
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(0x18181a))
                    .h(px(117.))
                    .justify_around()
                    .px(px(8.))
                    .child(self.mini_keyboard(if small { 79. } else { 134. }))
                    .child(
                        col()
                            .gap(px(8.))
                            .child(bold("CHERRY MX 1.1 TKL", if small { 12. } else { 14. }))
                            .child(label(
                                format!(
                                    "{} · {}",
                                    d.hid("046A:01BC"),
                                    if self.lights.sync[3] {
                                        "同步预览"
                                    } else {
                                        "独立预览"
                                    }
                                ),
                                12.,
                                MUTED,
                            )),
                    )
                    .child(icon("go", 13., DIM)),
            );
        let modes = col()
            .flex_1()
            .gap(px(12.))
            .child(
                row()
                    .justify_between()
                    .child(heading("风扇模式预览"))
                    .child(link("调节曲线", cx, |s| s.page = Page::Fan)),
            )
            .child(self.presets(cx));
        let mut page = col().gap(px(gap)).child(
            row()
                .justify_between()
                .child(bold("控制面板", 29.))
                .child(link(d.board_label(), cx, |s| s.settings = true)),
        );
        if w < 850. {
            page = page
                .child(monitor)
                .child(modes)
                .child(row().justify_around().child(board).child(external));
        } else {
            page = page
                .child(row().gap(px(gap)).child(board).child(monitor))
                .child(
                    row()
                        .items_start()
                        .gap(px(gap))
                        .mt(px((h - 800.).clamp(0., 55.)))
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
    fn missing_is_not_zero() {
        assert_eq!(reading(None, "RPM"), "—");
        assert_eq!(reading(Some(0.), "RPM"), "0 RPM");
        assert_eq!(percent(0, 0), None);
    }
}
