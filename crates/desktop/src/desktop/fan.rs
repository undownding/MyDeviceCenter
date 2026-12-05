use super::*;
use mdc_core::board::FanCommand;
const MODES: [(&str, &str); 5] = [
    ("安静", "quiet"),
    ("标准", "normal"),
    ("加速", "fast"),
    ("全速", "full"),
    ("自定义", "tune"),
];
const TEMPS: [u8; 8] = [25, 35, 45, 55, 65, 72, 75, 100];
const PRESETS: [[u8; 8]; 4] = [
    [15, 18, 23, 29, 42, 55, 75, 100],
    [20, 26, 34, 45, 60, 80, 100, 100],
    [30, 36, 47, 64, 80, 96, 100, 100],
    [100; 8],
];
type Curve = [(u8, u8); 8];

const Y_AXIS_WIDTH: f32 = 36.;
const TICK_WIDTH: f32 = 32.;
const TICK_HEIGHT: f32 = 18.;

struct FanLayout {
    compact: bool,
    page_gap: f32,
    column_gap: f32,
    chart_gap: f32,
    side: f32,
    panel_width: f32,
}

impl FanLayout {
    fn new(w: f32, h: f32) -> Self {
        let compact = w < 940. || h < 700.;
        // Scale spacing continuously so crossing the compact breakpoint never shrinks the plot.
        let chart_gap = (h * 0.012).clamp(8., 10.);
        let page_gap = 2. * chart_gap;
        let column_gap = (w * 0.027).clamp(20., 32.);
        let min_panel = (w * 0.22).clamp(192., 220.);
        let header = 32. + 44. + 2. * page_gap;
        // Tabs, PWM readout, half a tick above and below the plot, x labels and footer.
        let chart_labels = 36. + 20. + 3. * TICK_HEIGHT + 4. * chart_gap;
        let available_h = h - 2. * PAGE_PADDING_Y - header - chart_labels;
        let available_w = w - 2. * column_gap - Y_AXIS_WIDTH - TICK_WIDTH / 2.;
        let side = available_h
            .min(available_w - 2. * min_panel)
            .floor()
            .max(240.);
        Self {
            compact,
            page_gap,
            column_gap,
            chart_gap,
            side,
            panel_width: ((available_w - side) / 2.).min(300.),
        }
    }

    fn chart_width(&self) -> f32 {
        Y_AXIS_WIDTH + self.side + TICK_WIDTH / 2.
    }
}

// Both views keep the original order of other devices (including multiple GPUs).
pub(super) fn display_order(name: &str) -> (u8, u32) {
    match name {
        "CPU Fan" => (0, 0),
        "CPU Optional Fan" | "CPU OPT Fan" => (1, 0),
        "AIO Pump" => (2, 0),
        _ => match name.strip_prefix("Chassis Fan ") {
            Some(n) => (4, n.trim_start_matches('#').parse().unwrap_or(u32::MAX)),
            None => (3, 0),
        },
    }
}

fn channel_rows(
    headers: &mdc_core::board::FanHeaders,
    label: impl Fn(usize) -> String,
) -> Vec<(usize, String)> {
    let mut rows: Vec<_> = (0..headers.len())
        .filter(|&i| headers[i].is_some())
        .map(|i| (i, label(i)))
        .collect();
    rows.sort_by_key(|(_, name)| display_order(name));
    rows
}

fn preset(mode: usize) -> Curve {
    std::array::from_fn(|i| (TEMPS[i], PRESETS[mode][i]))
}
#[derive(Clone, Copy)]
struct Channel {
    points: Curve,
    fixed: bool,
    duty: u8,
    rise: u8,
    fall: u8,
}
impl Default for Channel {
    fn default() -> Self {
        Self {
            points: preset(1),
            fixed: false,
            duty: 45,
            rise: 20,
            fall: 40,
        }
    }
}
pub struct Fans {
    channels: Vec<Channel>,
    selected: usize,
    auto_select: bool,
    node: usize,
    mode: usize,
    live: Option<(usize, Channel)>,
    fault: bool,
}
impl Default for Fans {
    fn default() -> Self {
        Self {
            channels: vec![Channel::default()],
            selected: 0,
            auto_select: true,
            node: 3,
            mode: 1,
            live: None,
            fault: false,
        }
    }
}

impl Fans {
    pub fn release(&mut self) {
        self.live = None;
    }
    fn apply(&mut self) {
        self.auto_select = false;
        self.live = Some((self.selected, self.channel()));
        self.fault = false;
    }
    fn available(d: &Telemetry, i: usize) -> bool {
        d.sensors().is_some_and(|s| s.can_control(i as u8))
    }
    pub fn request(&mut self, d: &Telemetry) -> FanCommand {
        let Some((i, channel)) = self.live else {
            return FanCommand::Automatic;
        };
        if !Self::available(d, i) || d.sensors().is_some_and(|s| s.control_error.is_some()) {
            self.release();
            self.fault = true;
            return FanCommand::Automatic;
        }
        let s = d.sensors().unwrap();
        let previous = s.applied.filter(|v| v[0] == i as u8).map(|v| v[1]);
        FanCommand::Duty(
            i as u8,
            controlled_duty(channel, s.cpu_package_c.unwrap(), previous),
        )
    }

    fn channel(&self) -> Channel {
        let mut c = self
            .channels
            .get(self.selected)
            .copied()
            .unwrap_or_default();
        if self.mode < 4 {
            c.points = preset(self.mode);
            c.fixed = false;
        }
        c
    }
    fn edit(&mut self) -> &mut Channel {
        self.auto_select = false;
        if self.mode < 4 {
            for c in &mut self.channels {
                c.points = preset(self.mode);
                c.fixed = false;
            }
            self.mode = 4;
        }
        if self.selected >= self.channels.len() {
            self.channels.resize(self.selected + 1, Channel::default());
        }
        &mut self.channels[self.selected]
    }
    fn move_node(&mut self, x: i16, y: i16) {
        let i = self.node;
        let points = &mut self.edit().points;
        let (x0, y0) = if i == 0 {
            (0, 0)
        } else {
            (points[i - 1].0 + 1, points[i - 1].1)
        };
        let (x1, y1) = if i == 7 {
            (100, 100)
        } else {
            (points[i + 1].0 - 1, points[i + 1].1)
        };
        points[i] = (
            x.clamp(x0 as i16, x1 as i16) as u8,
            y.clamp(y0 as i16, y1 as i16) as u8,
        );
    }
    pub fn nudge(&mut self, k: &str) {
        let c = self.channel();
        if c.fixed {
            return;
        }
        let (dx, dy) = match k {
            "left" => (-1, 0),
            "right" => (1, 0),
            "up" => (0, 1),
            "down" => (0, -1),
            _ => return,
        };
        let (x, y) = c.points[self.node];
        self.move_node(x as i16 + dx, y as i16 + dy);
    }
    pub fn drag(&mut self, kind: Drag, x: f32, y: f32, first: bool) {
        let pct = (x * 100.).round() as u8;
        match kind {
            Drag::Duty => self.edit().duty = pct.max(1),
            Drag::Rise => self.edit().rise = ((pct + 2) / 5) * 5,
            Drag::Fall => self.edit().fall = ((pct + 2) / 5) * 5,
            Drag::Curve if !self.channel().fixed => {
                let t = x * 100.;
                let v = (1. - y) * 100.;
                if first {
                    self.node = self
                        .channel()
                        .points
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, p)| {
                            ((p.0 as f32 - t).powi(2) + (p.1 as f32 - v).powi(2)) as i32
                        })
                        .unwrap()
                        .0;
                } else {
                    self.move_node(t.round() as i16, v.round() as i16);
                }
            }
            _ => {}
        }
    }
}

fn target(c: Channel, temp: Option<f32>) -> String {
    if c.fixed {
        return format!("{}%", c.duty);
    }
    let Some(t) = temp else { return "—".into() };
    format!("{:.0}%", interpolate(c, t))
}
fn interpolate(c: Channel, t: f32) -> f32 {
    let mut result = c.points[0].1 as f32;
    for pair in c.points.windows(2) {
        let (a, b) = pair[0];
        let (x, y) = pair[1];
        if t <= a as f32 {
            break;
        }
        result = b as f32 + (y - b) as f32 * ((t - a as f32) / (x - a) as f32).min(1.);
    }
    result
}
fn controlled_duty(c: Channel, t: f32, prev: Option<u8>) -> u8 {
    if t >= 85. {
        return 100;
    }
    let target = if c.fixed {
        c.duty
    } else {
        interpolate(c, t).round() as u8
    };
    let last = prev.unwrap_or(100);
    let step = |time: u8| {
        if time == 0 {
            100
        } else {
            (1000u16 / time as u16).min(100) as u8
        }
    };
    target
        .clamp(
            last.saturating_sub(step(c.fall)),
            last.saturating_add(step(c.rise)),
        )
        .clamp(if t >= 75. { 75 } else { 40 }, 100)
}

fn plot(b: Bounds<Pixels>, win: &mut Window, c: Channel, node: usize, temp: Option<f32>) {
    let at = |x: f32, y: f32| {
        point(
            b.left() + b.size.width * (x / 100.),
            b.bottom() - b.size.height * (y / 100.),
        )
    };
    for i in 0..=10 {
        let v = i as f32 * 10.;
        line(win, &[at(v, 0.), at(v, 100.)], 1., LINE);
        line(win, &[at(0., v), at(100., v)], 1., LINE);
    }
    if let Some(t) = temp {
        let t = t.clamp(0., 100.);
        line(win, &[at(t, 0.), at(t, 100.)], 1., 0xf4bd42);
    }
    let mut pts = Vec::new();
    if c.fixed {
        pts.extend([at(0., c.duty as f32), at(100., c.duty as f32)])
    } else {
        pts.push(at(0., c.points[0].1 as f32));
        pts.extend(c.points.iter().map(|&(x, y)| at(x as f32, y as f32)));
        if c.points[7].0 < 100 {
            pts.push(at(100., c.points[7].1 as f32))
        }
    }
    let mut area = PathBuilder::fill();
    area.move_to(at(0., 0.));
    for p in &pts {
        area.line_to(*p)
    }
    area.line_to(at(100., 0.));
    area.close();
    if let Ok(path) = area.build() {
        win.paint_path(path, rgba(0xff294432))
    }
    line(win, &pts, 2., TEXT);
    if !c.fixed {
        for (i, p) in pts.iter().skip(1).take(8).enumerate() {
            dot(win, *p, if node == i { 8. } else { 6. }, TEXT);
            dot(
                win,
                *p,
                if node == i { 6. } else { 4. },
                if i == node { RED } else { 0x982336 },
            );
        }
    }
}
impl Desktop {
    pub fn presets(&self, cx: &mut Context<Self>) -> Div {
        let home = self.page == Page::Home;
        let mut buttons = row().gap(px(4.)).w_full();
        for (i, (name, glyph)) in MODES.iter().copied().enumerate() {
            let active = self.fan.mode == i;
            buttons = buttons.child(
                tap(("mode", i), cx, move |s| s.fan.mode = i)
                    .flex_1()
                    .h(px(if home { home::PREVIEW_HEIGHT } else { 44. }))
                    .justify_center()
                    .when(home, |button| button.flex_col())
                    .gap(px(8.))
                    .border_b_2()
                    .border_color(transparent_black())
                    .when(active, |d| {
                        d.border_color(rgb(RED)).bg(linear_gradient(
                            180.,
                            linear_color_stop(rgb(BG), 0.),
                            linear_color_stop(rgb(0x40181f), 1.),
                        ))
                    })
                    .child(icon(
                        glyph,
                        if home { 26. } else { 19. },
                        if active { RED } else { MUTED },
                    ))
                    .child(label(name, 14., if active { TEXT } else { MUTED })),
            )
        }
        buttons
    }
    pub fn fans(&mut self, w: f32, h: f32, cx: &mut Context<Self>) -> Div {
        if let Some(reason) = self.data.fan_read_only() {
            let mut panel = col()
                .gap(px(18.))
                .child(
                    row()
                        .justify_between()
                        .child(page_title("风扇监控"))
                        .child(self.board_controls(cx)),
                )
                .child(label(
                    format!("只读 · {reason}，不会发送调速指令。"),
                    14.,
                    MUTED,
                ));
            let mut count = 0;
            if let Some(s) = self.data.sensors() {
                for c in s.monitor_fans() {
                    count += 1;
                    panel = panel.child(
                        row()
                            .bg(rgb(PANEL))
                            .p(px(14.))
                            .gap(px(12.))
                            .child(icon("fan", 18., DIM))
                            .child(
                                label(format!("{} · {}", c.chip, c.name), 14., TEXT)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(bold(format!("{:.0} RPM", c.value), 15.)),
                    );
                }
            }
            if count == 0 {
                panel = panel.child(label("暂无风扇转速读数", 14., DIM));
            }
            return panel;
        }
        let headers = self.data.fan_headers().unwrap_or_default();
        self.fan
            .channels
            .resize(headers.len().max(1), Channel::default());
        let rows = channel_rows(headers, |i| self.data.fan_label(i));
        // Keep the physical selection across refreshes, even if the list reorders.
        if (self.fan.auto_select || !rows.iter().any(|(i, _)| *i == self.fan.selected))
            && let Some((first, _)) = rows.first()
        {
            self.fan.selected = *first;
        }
        let f = &self.fan;
        let c = f.channel();
        let temp = self.data.sensors().and_then(|s| s.cpu_package_c);
        let layout = FanLayout::new(w, h);
        let compact = layout.compact;
        let mut channels = col()
            .gap(px(4.))
            .flex_none()
            .w(px(layout.panel_width))
            .child(
                row()
                    .h(px(36.))
                    .pr(px(10.))
                    .justify_between()
                    .child(heading("风扇通道"))
                    .child(label("RPM", 12., DIM)),
            );
        for (i, name) in rows {
            let active = f.selected == i;
            channels = channels.child(
                tap(("fan", i), cx, move |s| {
                    s.fan.selected = i;
                    s.fan.auto_select = false;
                })
                .gap(px(if compact { 5. } else { 8. }))
                .px(px(if compact { 6. } else { 10. }))
                .h(px(if compact { 34. } else { 44. }))
                .border_l_2()
                .border_color(transparent_black())
                .when(active, |d| d.bg(rgb(0x302026)).border_color(rgb(RED)))
                .child(icon("fan", 16., if active { RED } else { DIM }))
                .child(
                    label(
                        name,
                        if compact { 13. } else { 14. },
                        if active { TEXT } else { MUTED },
                    )
                    .flex_1()
                    .min_w_0()
                    .truncate(),
                )
                .child(
                    label(
                        self.data.rpm(i).map_or("—".into(), |r| format!("{r:.0}")),
                        14.,
                        TEXT,
                    )
                    .flex_none(),
                ),
            );
        }
        let node = f.node;
        let (x, y) = c.points[node];
        let chart = col()
            .flex_none()
            .w(px(layout.chart_width()))
            .gap(px(layout.chart_gap))
            .child(
                row()
                    .child(tab("智能模式", !c.fixed, cx, |s| {
                        s.fan.edit().fixed = false
                    }))
                    .child(tab("固定转速", c.fixed, cx, |s| {
                        s.fan.edit().fixed = true
                    })),
            )
            .child(
                row()
                    .justify_between()
                    .child(label("PWM (%)", 13., MUTED))
                    .child(label(
                        if c.fixed {
                            format!("固定 {}%", c.duty)
                        } else {
                            format!("节点 {} · {x} °C / {y}%", node + 1)
                        },
                        13.,
                        TEXT,
                    )),
            )
            .child(
                row()
                    .child(
                        col()
                            .w(px(Y_AXIS_WIDTH))
                            .pr(px(12.))
                            .items_end()
                            .h(px(layout.side + TICK_HEIGHT))
                            .justify_between()
                            .children((0..=5).rev().map(|i| label((i * 20).to_string(), 12., DIM))),
                    )
                    .child(
                        widgets::surface(Drag::Curve, cx, move |b, win| {
                            plot(b, win, c, node, temp)
                        })
                        .flex_none()
                        .size(px(layout.side)),
                    ),
            )
            .child(
                row()
                    .ml(px(Y_AXIS_WIDTH - TICK_WIDTH / 2.))
                    .justify_between()
                    .children((0..=5).map(|i| {
                        label(format!("{}°", i * 20), 12., DIM)
                            .w(px(TICK_WIDTH))
                            .text_center()
                    })),
            )
            .child(
                row()
                    .justify_between()
                    .child(label(
                        temp.map_or("CPU Package —".into(), |t| {
                            format!("CPU Package {t:.1} °C")
                        }),
                        12.,
                        0xf4bd42,
                    ))
                    .child(label(
                        if c.fixed {
                            "拖动占空比滑块"
                        } else {
                            "拖动节点或用方向键微调"
                        },
                        12.,
                        DIM,
                    )),
            );
        let mut params = col()
            .w(px(layout.panel_width))
            .flex_none()
            .gap(px(if compact { 10. } else { 18. }))
            .child(row().h(px(36.)).child(heading("转速反馈")))
            .child(
                row()
                    .justify_between()
                    .child(
                        label(self.data.fan_label(f.selected), 13., MUTED)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(4.))
                            .child(bold(
                                self.data
                                    .rpm(f.selected)
                                    .map_or("—".into(), |v| format!("{v:.0}")),
                                18.,
                            ))
                            .child(label("RPM", 12., DIM)),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .child(label("预览 PWM", 13., MUTED))
                    .child(bold(target(c, temp), 16.)),
            );
        if c.fixed {
            params = params.child(slider(
                "固定占空比",
                Drag::Duty,
                c.duty,
                format!("{}%", c.duty),
                cx,
            ))
        }
        params = params
            .child(slider(
                "加速时间",
                Drag::Rise,
                c.rise,
                format!("{:.1} s", c.rise as f32 / 10.),
                cx,
            ))
            .child(slider(
                "减速时间",
                Drag::Fall,
                c.fall,
                format!("{:.1} s", c.fall as f32 / 10.),
                cx,
            ))
            .child(self.board_controls(cx));
        if Fans::available(&self.data, f.selected) {
            params = params.child(
                btn("应用至当前风扇", cx, |s| s.fan.apply())
                    .bg(rgb(0xb4142b))
                    .border_color(rgb(RED)),
            );
        } else if self.data.board.is_some() {
            params = params.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(DIM))
                    .child("此通道缺少有效反馈或控制接口，仅可预览。"),
            );
        }
        if let Some((i, _)) = f.live {
            let name = self.data.fan_label(i);
            let ack = self
                .data
                .sensors()
                .and_then(|s| s.applied)
                .filter(|v| v[0] == i as u8);
            params = params
                .child(label(
                    ack.map_or_else(
                        || format!("{name} · 等待反馈"),
                        |v| format!("{name} · 已请求 {}%", v[1]),
                    ),
                    if compact { 12. } else { 13. },
                    RED_LIGHT,
                ))
                .child(btn("恢复主板自动控制", cx, |s| s.fan.release()));
        } else if f.fault {
            params = params.child(
                div()
                    .text_color(rgb(0xffbf69))
                    .child("反馈中断，已停止调节。"),
            );
        }
        let panel_span = layout.panel_width + layout.column_gap;
        let preset_width = panel_span + layout.chart_width();
        let page = col()
            .w(px(preset_width + panel_span))
            .gap(px(layout.page_gap))
            .child(
                row()
                    .justify_between()
                    .child(page_title("风扇调节"))
                    .child(label(
                        format!(
                            "固件策略 {} · 应用后仅控制一路，最低 40%，85 °C 全速",
                            self.data.profile()
                        ),
                        13.,
                        MUTED,
                    )),
            )
            .child(
                row()
                    .justify_between()
                    .gap(px(layout.column_gap))
                    .child(div().w(px(preset_width)).child(self.presets(cx)))
                    .child(btn("恢复默认值", cx, |s| s.fan = Fans::default())),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(layout.column_gap))
                    .child(channels)
                    .child(chart)
                    .child(params),
            );
        row().justify_center().child(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_plot_fits_between_panels_and_above_footer() {
        for (width, height) in [(980., 640.), (1280., 720.), (1440., 900.), (1920., 1080.)] {
            for rail in [176., 58.] {
                let w = width - rail - 2. * if width < 1200. { 24. } else { 32. };
                let h = height - TITLEBAR_HEIGHT;
                let layout = FanLayout::new(w, h);
                let columns = layout.chart_width() + 2. * (layout.panel_width + layout.column_gap);
                let header = 32. + 44. + 2. * layout.page_gap;
                let chart = 36. + 20. + layout.side + 3. * 18. + 4. * layout.chart_gap;
                assert!(columns <= w + 0.01);
                assert!(header + chart + 2. * PAGE_PADDING_Y <= h + 0.01);
                assert!((192. ..=300.).contains(&layout.panel_width));
                assert!(layout.side >= 275.);
            }
        }
    }

    #[test]
    fn sorted_rows_keep_physical_indices_and_skip_the_unused_header() {
        let headers = mdc_core::board::fan_headers("TX GAMING B860M WIFI").unwrap();
        let rows = channel_rows(headers, |i| headers[i].unwrap().to_owned());
        assert_eq!(
            rows.iter().map(|r| r.0).collect::<Vec<_>>(),
            [1, 5, 6, 0, 2, 3]
        );
        let b660_headers = mdc_core::board::fan_headers("TUF GAMING B660M-PLUS WIFI D4").unwrap();
        let b660_rows = channel_rows(b660_headers, |i| b660_headers[i].unwrap().to_owned());
        assert_eq!(
            b660_rows.iter().map(|r| r.0).collect::<Vec<_>>(),
            [1, 2, 5, 0, 3, 4]
        );
        let mut names = [
            "Chassis Fan 10",
            "GPU Fan",
            "Chassis Fan 2",
            "GPU #1 Fan",
            "CPU OPT Fan",
            "CPU Fan",
        ];
        names.sort_by_key(|n| display_order(n));
        assert_eq!(
            names,
            [
                "CPU Fan",
                "CPU OPT Fan",
                "GPU Fan",
                "GPU #1 Fan",
                "Chassis Fan 2",
                "Chassis Fan 10"
            ]
        );
    }

    #[test]
    fn hot_cpu_overrides_fixed_mode_and_slow_ramps() {
        let c = Channel {
            fixed: true,
            duty: 1,
            rise: 100,
            fall: 100,
            ..Default::default()
        };
        assert_eq!(controlled_duty(c, 50., Some(40)), 40);
        assert_eq!(controlled_duty(c, 76., Some(40)), 75);
        assert_eq!(controlled_duty(c, 85., Some(40)), 100);
        assert_eq!(controlled_duty(c, 40., Some(90)), 80);
    }
    #[test]
    fn edits_are_monotone_and_local() {
        let mut f = Fans::default();
        f.move_node(100, 0);
        assert_eq!(f.channel().points[3], (64, 34));
        f.selected = 1;
        assert_eq!(f.channel().points, preset(1));
        assert_eq!(target(f.channel(), Some(30.)), "23%");
        assert_eq!(target(f.channel(), None), "—");
    }
}
