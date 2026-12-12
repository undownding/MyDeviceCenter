use super::*;
use mdc_core::board::{
    ChannelConfig, Curve, FanConfig, effective_temp, interpolate, load_config, preset,
    service_config_path,
};
use mdc_service::BoardReply;

const MODES: [(&str, &str); 5] = [
    ("安静", "quiet"),
    ("标准", "normal"),
    ("加速", "fast"),
    ("全速", "full"),
    ("自定义", "tune"),
];
const TEMP_SOURCES: [(&str, u32); 3] = [("CPU", 0xf4bd42), ("GPU", 0x4ecdc4), ("主板", 0xa78bfa)];
const INACTIVE_SOURCE_ALPHA: u32 = 0x73;

const Y_AXIS_WIDTH: f32 = 36.;
const TICK_WIDTH: f32 = 32.;
const TICK_HEIGHT: f32 = 18.;
const SOURCE_ROW_HEIGHT: f32 = 18.;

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
        // Tabs, PWM readout, half a tick above and below the plot, x labels, temp sources and hint.
        let chart_labels = 36. + 20. + 3. * TICK_HEIGHT + SOURCE_ROW_HEIGHT + 5. * chart_gap;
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
        "CPU Fan" | "CPU" | "CPU Fan #1" => (0, 0),
        "CPU Optional Fan" | "CPU OPT Fan" | "CPU_OPT" | "CPU Fan Optional" | "CPU Fan #2" => {
            (1, 0)
        }
        "AIO Pump" => (2, 0),
        _ => match name
            .strip_prefix("Chassis Fan ")
            .or_else(|| name.strip_prefix("System Fan "))
        {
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

pub struct Fans {
    config: FanConfig,
    selected: usize,
    auto_select: bool,
    node: usize,
    dragging: Option<(usize, usize, ChannelConfig)>,
    drag_snapshot: Option<FanConfig>,
    history: Vec<FanConfig>,
    dirty: bool,
}
impl Default for Fans {
    fn default() -> Self {
        Self {
            config: FanConfig::default(),
            selected: 0,
            auto_select: true,
            node: 3,
            dragging: None,
            drag_snapshot: None,
            history: Vec::new(),
            dirty: false,
        }
    }
}

impl Fans {
    pub fn load() -> Self {
        let config = service_config_path()
            .and_then(|p| load_config(&p))
            .unwrap_or_default();
        Self {
            config,
            ..Default::default()
        }
    }
    fn snapshot(&self) -> FanConfig {
        self.config.clone()
    }
    fn persist(&mut self) {
        self.dirty = true;
    }
    fn restore_snapshot(&mut self, snap: FanConfig) {
        self.config = snap;
        self.dragging = None;
        self.drag_snapshot = None;
    }
    pub fn clear_history(&mut self) {
        self.history.clear();
    }
    fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }
    fn undo(&mut self) {
        if let Some(prev) = self.history.pop() {
            self.restore_snapshot(prev);
            self.persist();
        }
    }
    fn release_by_user(&mut self) {
        if !self.is_active() {
            return;
        }
        let prev = self.snapshot();
        self.config.all_active = false;
        self.config.controlled.clear();
        self.dragging = None;
        self.drag_snapshot = None;
        self.history.push(prev);
        self.persist();
    }
    fn reset_defaults(&mut self, headers: Option<&mdc_core::board::FanHeaders>) {
        let prev = self.snapshot();
        let mut next = FanConfig::default();
        next.sync_headers(headers);
        self.config = next;
        self.dragging = None;
        self.drag_snapshot = None;
        if self.config != prev {
            self.history.push(prev);
            self.persist();
        }
    }
    pub fn commit_drag(&mut self) {
        let mut changed = false;
        if let Some((slot, _, _)) = self.dragging.take() {
            self.config.controlled.insert(slot);
            changed = true;
        }
        if let Some(before) = self.drag_snapshot.take()
            && self.config != before
        {
            self.history.push(before);
            changed = true;
        }
        if changed {
            self.persist();
        }
    }
    pub fn cancel_drag(&mut self) {
        if let Some(before) = self.drag_snapshot.take() {
            self.restore_snapshot(before);
            return;
        }
        if let Some((slot, prev_mode, saved)) = self.dragging.take() {
            if let Some(c) = self.config.channels.get_mut(slot) {
                *c = saved;
            }
            self.config.mode = prev_mode;
        }
    }
    fn sync_headers(&mut self, headers: Option<&mdc_core::board::FanHeaders>) {
        self.config.sync_headers(headers);
    }
    pub fn sync_from_service(
        &mut self,
        service_config: Option<FanConfig>,
        headers: Option<&mdc_core::board::FanHeaders>,
    ) {
        self.config.sync_headers(headers);
        if !self.dirty
            && self.dragging.is_none()
            && self.drag_snapshot.is_none()
            && let Some(mut remote) = service_config
        {
            remote.sync_headers(headers);
            if remote != self.config {
                self.config = remote;
            }
        }
    }
    pub fn take_reply(&mut self, d: &Telemetry) -> BoardReply {
        if let Some(s) = d.sensors() {
            if self.dirty {
                self.config.motherboard = Some(s.motherboard.clone());
            } else if self.config.is_active() && !self.config.matches_board(&s.motherboard) {
                self.config = FanConfig::default();
            }
        }
        self.config.sync_headers(d.fan_headers());
        if self.dirty && self.dragging.is_none() && self.drag_snapshot.is_none() {
            self.dirty = false;
            BoardReply::SetConfig(self.config.clone())
        } else {
            BoardReply::Keep
        }
    }
    fn is_active(&self) -> bool {
        self.config.is_active()
    }
    fn is_channel_active(&self, i: usize) -> bool {
        self.config.is_channel_active(i)
    }
    fn select_mode(&mut self, mode: usize) {
        let mode = mode.min(4);
        if self.config.mode == mode && self.config.all_active {
            return;
        }
        let prev = self.snapshot();
        self.config.mode = mode;
        self.config.all_active = true;
        self.history.push(prev);
        self.persist();
    }
    fn available(d: &Telemetry, i: usize) -> bool {
        d.sensors().is_some_and(|s| s.can_control(i as u8))
    }
    fn supports_multi_source(&self, d: &Telemetry, i: usize) -> bool {
        if self.channel_at(i).aio_pump {
            return false;
        }
        if let Some(s) = d.sensors() {
            return s.can_control(i as u8);
        }
        d.system()
            .and_then(|s| s.board.as_deref())
            .and_then(mdc_core::board::fan_profile)
            .is_some_and(|p| p.allows(i as u8))
    }

    fn channel_at(&self, index: usize) -> ChannelConfig {
        self.config.channel_at(index)
    }
    fn channel(&self) -> ChannelConfig {
        self.channel_at(self.selected)
    }
    /// Edit per-channel settings (temp sources, rise/fall times) without leaving the current profile.
    fn channel_mut(&mut self) -> &mut ChannelConfig {
        self.auto_select = false;
        if self.selected >= self.config.channels.len() {
            self.config
                .channels
                .resize(self.selected + 1, ChannelConfig::default());
        }
        &mut self.config.channels[self.selected]
    }
    /// Edit curve/fixed duty: freezes the default presets by switching to Custom.
    /// When `defer` is true (mouse drag in progress), defers applying to hardware until mouse release.
    fn edit_curve(&mut self, defer: bool) -> &mut ChannelConfig {
        self.auto_select = false;
        if self.selected >= self.config.channels.len() {
            self.config
                .channels
                .resize(self.selected + 1, ChannelConfig::default());
        }
        if defer {
            if self.drag_snapshot.is_none() {
                self.drag_snapshot = Some(self.snapshot());
            }
            if self.dragging.is_none() {
                self.dragging = Some((self.selected, self.config.mode, self.channel()));
            }
        }
        if self.config.mode < 4 {
            let mode = self.config.mode;
            for c in &mut self.config.channels {
                c.points = preset(if c.aio_pump { 3 } else { mode });
                c.fixed = false;
            }
            self.config.mode = 4;
        }
        if !defer {
            self.config.controlled.insert(self.selected);
        }
        &mut self.config.channels[self.selected]
    }
    fn toggle_source(&mut self, index: usize) {
        if index >= 3 || self.channel().aio_pump {
            return;
        }
        let current = self.channel();
        if current.sources[index] && current.sources.iter().filter(|&&b| b).count() <= 1 {
            return;
        }
        let prev = self.snapshot();
        let c = self.channel_mut();
        c.sources[index] = !c.sources[index];
        if c.sources[index] {
            self.config.controlled.insert(self.selected);
        }
        self.history.push(prev);
        self.persist();
    }
    fn set_fixed(&mut self, fixed: bool) {
        if self.channel().fixed == fixed {
            return;
        }
        let prev = self.snapshot();
        self.edit_curve(false).fixed = fixed;
        self.history.push(prev);
        self.persist();
    }
    fn move_node(&mut self, x: i16, y: i16, defer: bool) {
        let i = self.node;
        let prev = (!defer).then(|| self.snapshot());
        let base_points = if defer {
            self.dragging.map(|(_, _, saved)| saved.points)
        } else {
            None
        };
        let points = &mut self.edit_curve(defer).points;
        if let Some(base) = base_points {
            *points = base;
        }
        cascade_move_node(points, i, x, y);
        if let Some(before) = prev
            && self.config != before
        {
            self.history.push(before);
            self.persist();
        }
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
        self.move_node(x as i16 + dx, y as i16 + dy, false);
    }
    pub fn drag(&mut self, kind: Drag, x: f32, y: f32, first: bool) {
        let pct = (x * 100.).round() as u8;
        match kind {
            Drag::Duty => self.edit_curve(true).duty = pct.min(100),
            Drag::Rise => {
                if self.drag_snapshot.is_none() {
                    self.drag_snapshot = Some(self.snapshot());
                }
                self.channel_mut().rise = ((pct + 2) / 5) * 5;
            }
            Drag::Fall => {
                if self.drag_snapshot.is_none() {
                    self.drag_snapshot = Some(self.snapshot());
                }
                self.channel_mut().fall = ((pct + 2) / 5) * 5;
            }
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
                    self.move_node(t.round() as i16, v.round() as i16, true);
                }
            }
            _ => {}
        }
    }
}

fn cascade_move_node(points: &mut Curve, i: usize, x: i16, y: i16) {
    // 为两侧节点预留至少 1°C 间隔；碰撞时逐级推动，直到曲线边界。
    let new_x = x.clamp(i as i16, 100 - (points.len() - 1 - i) as i16) as u8;
    let new_y = y.clamp(0, 100) as u8;
    points[i] = (new_x, new_y);
    for j in (i + 1)..points.len() {
        points[j].0 = points[j].0.max(points[j - 1].0 + 1);
        if points[j].1 < points[j - 1].1 {
            points[j].1 = points[j - 1].1;
        }
    }
    for j in (0..i).rev() {
        points[j].0 = points[j].0.min(points[j + 1].0 - 1);
        if points[j].1 > points[j + 1].1 {
            points[j].1 = points[j + 1].1;
        }
    }
}

fn target(c: ChannelConfig, temp: Option<f32>) -> String {
    if c.fixed {
        return format!("{}%", c.duty);
    }
    let Some(t) = temp else { return "—".into() };
    format!("{:.0}%", interpolate(c, t))
}

fn plot(
    b: Bounds<Pixels>,
    win: &mut Window,
    c: ChannelConfig,
    node: usize,
    temps: [Option<f32>; 3],
    winning: Option<usize>,
) {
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
    // Draw enabled non-winning temperature markers first at reduced opacity, then active at 100%.
    for i in 0..3 {
        if c.sources[i]
            && winning != Some(i)
            && let Some(t) = temps[i]
        {
            let t = t.clamp(0., 100.);
            line_rgba(
                win,
                &[at(t, 0.), at(t, 100.)],
                1.,
                (TEMP_SOURCES[i].1 << 8) | INACTIVE_SOURCE_ALPHA,
            );
        }
    }
    if let Some(i) = winning
        && let Some(t) = temps[i]
    {
        let t = t.clamp(0., 100.);
        line_rgba(
            win,
            &[at(t, 0.), at(t, 100.)],
            1.5,
            (TEMP_SOURCES[i].1 << 8) | 0xff,
        );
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
            let active = self.fan.config.mode == i;
            buttons = buttons.child(
                tap(("mode", i), cx, move |s| s.fan.select_mode(i))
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
        self.fan.sync_headers(Some(headers));
        let rows = channel_rows(headers, |i| self.data.fan_label(i));
        // Keep the physical selection across refreshes, even if the list reorders.
        if (self.fan.auto_select || !rows.iter().any(|(i, _)| *i == self.fan.selected))
            && let Some((first, _)) = rows.first()
        {
            self.fan.selected = *first;
        }
        let f = &self.fan;
        let show_sources = f.supports_multi_source(&self.data, f.selected);
        let mut c = f.channel();
        if !show_sources {
            c.sources = [true, false, false];
        }
        let temps = self.data.temps();
        let active_source = effective_temp(c.sources, temps);
        let winning = active_source.map(|(i, _)| i);
        let temp = active_source.map(|(_, t)| t);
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
            let read_only = self
                .data
                .sensors()
                .is_some_and(|s| !s.controls.contains(&(i as u8)));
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
                        if read_only {
                            format!("{name} · 只读")
                        } else {
                            name
                        },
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
        let mut source_row = row()
            .h(px(SOURCE_ROW_HEIGHT))
            .gap(px(if compact { 8. } else { 14. }));
        if show_sources {
            for (idx, &(name, color)) in TEMP_SOURCES.iter().enumerate() {
                let enabled = c.sources[idx];
                let is_winning = winning == Some(idx);
                let tint = if !enabled {
                    rgba((DIM << 8) | 0xff)
                } else if is_winning {
                    rgba((color << 8) | 0xff)
                } else {
                    rgba((color << 8) | INACTIVE_SOURCE_ALPHA)
                };
                let reading = temps[idx].map_or("—".into(), |t| format!("{t:.1}°C"));
                source_row = source_row.child(
                    tap(("temp-source", idx), cx, move |s| s.fan.toggle_source(idx))
                        .h(px(SOURCE_ROW_HEIGHT))
                        .px(px(3.))
                        .gap(px(5.))
                        .rounded(px(3.))
                        .child(
                            div()
                                .size(px(12.))
                                .flex_none()
                                .border_1()
                                .border_color(tint)
                                .rounded(px(2.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(enabled, |d| d.child(div().size(px(6.)).bg(tint))),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .text_color(tint)
                                .whitespace_nowrap()
                                .child(format!("{name} {reading}")),
                        ),
                );
            }
        } else {
            source_row = source_row.child(label(
                temps[0].map_or("CPU Package —".into(), |t| {
                    format!("CPU Package {t:.1} °C")
                }),
                12.,
                TEMP_SOURCES[0].1,
            ));
        }
        let chart = col()
            .flex_none()
            .w(px(layout.chart_width()))
            .gap(px(layout.chart_gap))
            .child(
                row()
                    .child(tab("智能模式", !c.fixed, cx, |s| {
                        s.fan.set_fixed(false)
                    }))
                    .child(tab("固定转速", c.fixed, cx, |s| s.fan.set_fixed(true))),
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
                            plot(b, win, c, node, temps, winning)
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
            .child(source_row)
            .child(row().justify_end().child(label(
                if c.fixed {
                    "拖动占空比滑块"
                } else {
                    "拖动节点或用方向键微调"
                },
                12.,
                DIM,
            )));
        let current_pwm = self
            .data
            .fan_pwm(f.selected)
            .map_or("—".into(), |v| format!("{:.0}%", v.round()));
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
            )
            .child(
                row()
                    .justify_between()
                    .child(label("当前 PWM", 13., MUTED))
                    .child(bold(current_pwm, 16.)),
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
            ));
        let selected_available = Fans::available(&self.data, f.selected);
        if !selected_available && self.data.board.is_some() {
            params = params.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(DIM))
                    .child("此通道缺少有效反馈或控制接口，仅可预览。"),
            );
        }
        if self.data.config_save_failed {
            params = params.child(
                div()
                    .text_color(rgb(0xffbf69))
                    .child("风扇配置未保存，服务重启后可能恢复旧设置。"),
            );
        } else if f.is_active() {
            let name = self.data.fan_label(f.selected);
            let ack = self
                .data
                .sensors()
                .and_then(|s| s.applied_duty(f.selected as u8));
            let active_count = self.data.sensors().map_or(0, |s| s.applied_fans.len());
            let status = if let Some(duty) = ack {
                format!("{name} · 已请求 {duty}%")
            } else if selected_available && f.is_channel_active(f.selected) {
                format!("{name} · 等待反馈")
            } else if active_count > 0 {
                format!("已接管 {active_count} 路风扇")
            } else {
                "等待主板反馈".into()
            };
            params = params.child(label(status, if compact { 12. } else { 13. }, RED_LIGHT));
        } else if self
            .data
            .sensors()
            .is_some_and(|s| s.control_error.is_some())
        {
            params = params.child(
                div()
                    .text_color(rgb(0xffbf69))
                    .child("反馈中断，已停止调节。"),
            );
        }
        params = params.child(btn_enabled(
            "撤销上一次修改",
            f.can_undo(),
            cx,
            |s| s.fan.undo(),
        ));
        if f.is_active() {
            params = params.child(btn("恢复主板自动控制", cx, |s| {
                s.fan.release_by_user()
            }));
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
                        format!("固件策略 {}", self.data.profile()),
                        13.,
                        MUTED,
                    )),
            )
            .child(
                row()
                    .justify_between()
                    .gap(px(layout.column_gap))
                    .child(div().w(px(preset_width)).child(self.presets(cx)))
                    .child(btn("恢复默认值", cx, |s| {
                        let headers = s.data.fan_headers();
                        s.fan.reset_defaults(headers);
                    })),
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
                let chart =
                    36. + 20. + layout.side + 3. * 18. + SOURCE_ROW_HEIGHT + 5. * layout.chart_gap;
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
        let c = ChannelConfig {
            fixed: true,
            duty: 1,
            rise: 100,
            fall: 100,
            ..Default::default()
        };
        assert_eq!(mdc_core::board::controlled_duty(c, 50., 50., Some(40)), 30);
        assert_eq!(mdc_core::board::controlled_duty(c, 50., 50., Some(10)), 1);
        assert_eq!(mdc_core::board::controlled_duty(c, 50., 76., Some(40)), 75);
        assert_eq!(mdc_core::board::controlled_duty(c, 50., 85., Some(40)), 100);
        assert_eq!(mdc_core::board::controlled_duty(c, 40., 40., Some(90)), 80);
    }
    #[test]
    fn edits_are_monotone_and_local() {
        let mut f = Fans::default();
        f.move_node(100, 0, false);
        assert_eq!(f.config.mode, 4);
        assert!(f.config.controlled.contains(&0));
        assert!(!f.config.all_active);
        // Node 3 pushes all right neighbors to the boundary and lowers left neighbors to 0%.
        assert_eq!(f.channel().points[3], (96, 0));
        assert_eq!(
            f.channel().points.map(|p| p.0),
            [25, 35, 45, 96, 97, 98, 99, 100]
        );
        assert!(f.channel().points[0..=3].iter().all(|p| p.1 == 0));
        assert_eq!(f.channel().points[4].1, 60);
        f.selected = 1;
        assert_eq!(f.channel().points, preset(1));
        assert_eq!(target(f.channel(), Some(30.)), "23%");
        assert_eq!(target(f.channel(), None), "—");
    }
    #[test]
    fn cascading_curve_lifts_right_and_lowers_left_neighbors() {
        let mut f = Fans {
            node: 0,
            ..Default::default()
        };
        // Drag node 0 (leftmost) all the way up to 100% -> lifts all right nodes to 100%.
        f.drag(Drag::Curve, 0.25, 0.0, false);
        assert!(f.channel().points.iter().all(|p| p.1 == 100));
        // Pulling back down before mouse release rebounds right nodes smoothly to their pre-drag values.
        f.drag(Drag::Curve, 0.25, 0.50, false);
        assert_eq!(
            f.channel().points.map(|p| p.1),
            [50, 50, 50, 50, 60, 80, 100, 100]
        );
        f.commit_drag();
        // Drag node 2 down to 10% -> lowers nodes 0..=2 to 10%, leaves node 3..7 unchanged.
        f.node = 2;
        f.drag(Drag::Curve, 0.45, 0.90, false);
        assert_eq!(
            f.channel().points.map(|p| p.1),
            [10, 10, 10, 50, 60, 80, 100, 100]
        );
        f.commit_drag();
    }
    #[test]
    fn horizontal_collisions_push_only_reached_neighbors() {
        let original = preset(1);
        let mut points = original;
        cascade_move_node(&mut points, 3, 44, 45);
        assert_eq!(points.map(|p| p.0), [25, 35, 43, 44, 65, 72, 75, 100]);
        points = original;
        cascade_move_node(&mut points, 3, 30, 45);
        assert_eq!(points.map(|p| p.0), [25, 28, 29, 30, 65, 72, 75, 100]);
        points = original;
        cascade_move_node(&mut points, 3, 70, 45);
        assert_eq!(points.map(|p| p.0), [25, 35, 45, 70, 71, 72, 75, 100]);
        points = original;
        cascade_move_node(&mut points, 3, 74, 45);
        assert_eq!(points.map(|p| p.0), [25, 35, 45, 74, 75, 76, 77, 100]);
        assert_eq!(points.map(|p| p.1), original.map(|p| p.1));
    }
    #[test]
    fn horizontal_cascade_reserves_space_at_both_boundaries() {
        for i in 0..8 {
            for x in [-100, 200] {
                let mut points = preset(1);
                cascade_move_node(&mut points, i, x, preset(1)[i].1 as i16);
                assert_eq!(points[i].0, if x < 0 { i as u8 } else { 93 + i as u8 });
                assert!(points.windows(2).all(|p| p[0].0 < p[1].0));
                assert!(points.iter().all(|p| p.0 <= 100));
                assert_eq!(points.map(|p| p.1), preset(1).map(|p| p.1));
            }
        }
    }
    #[test]
    fn horizontal_drag_rebounds_and_supports_cancel_and_undo() {
        let mut f = Fans::default();
        let before = f.config.clone();
        f.drag(Drag::Curve, 0.55, 0.55, true);
        f.drag(Drag::Curve, 0.30, 0.55, false);
        assert_eq!(
            f.channel().points.map(|p| p.0),
            [25, 28, 29, 30, 65, 72, 75, 100]
        );
        f.drag(Drag::Curve, 0.74, 0.55, false);
        assert_eq!(
            f.channel().points.map(|p| p.0),
            [25, 35, 45, 74, 75, 76, 77, 100]
        );
        f.drag(Drag::Curve, 0.55, 0.55, false);
        assert_eq!(f.channel().points, preset(1));
        f.drag(Drag::Curve, 0.74, 0.55, false);
        f.cancel_drag();
        assert_eq!(f.config, before);
        assert!(!f.dirty);
        f.drag(Drag::Curve, 0.55, 0.55, true);
        f.drag(Drag::Curve, 0.74, 0.55, false);
        f.commit_drag();
        assert_eq!(f.history.len(), 1);
        f.undo();
        assert_eq!(f.config, before);
    }
    #[test]
    fn horizontal_keyboard_nudges_push_neighbors() {
        let mut f = Fans::default();
        f.move_node(64, 45, false);
        f.nudge("right");
        assert_eq!(
            f.channel().points.map(|p| p.0),
            [25, 35, 45, 65, 66, 72, 75, 100]
        );
        f.move_node(46, 45, false);
        f.nudge("left");
        assert_eq!(
            f.channel().points.map(|p| p.0),
            [25, 35, 44, 45, 66, 72, 75, 100]
        );
    }
    #[test]
    fn undo_records_drag_on_release_and_clears_on_page_leave() {
        let mut f = Fans::default();
        assert!(!f.can_undo());
        // Mid-drag does not add an undo entry yet.
        f.drag(Drag::Curve, 0.55, 0.55, true);
        f.drag(Drag::Curve, 0.55, 0.30, false);
        f.drag(Drag::Curve, 0.55, 0.20, false);
        assert!(!f.can_undo());
        // Releasing records exactly one undo step for the whole drag.
        f.commit_drag();
        assert_eq!(f.history.len(), 1);
        assert!(f.can_undo());
        // Another edit adds a second step; undoing twice restores the initial state.
        f.select_mode(0);
        assert_eq!(f.history.len(), 2);
        f.undo();
        assert_eq!(f.config.mode, 4);
        assert_eq!(f.history.len(), 1);
        f.undo();
        assert_eq!(f.config.mode, 1);
        assert!(!f.is_active());
        assert!(!f.can_undo());
        // Leaving the page clears history.
        f.select_mode(2);
        assert!(f.can_undo());
        f.clear_history();
        assert!(!f.can_undo());
    }
    #[test]
    fn curve_drag_only_applies_on_mouse_release() {
        let mut f = Fans::default();
        let before = f.channel().points;
        // Dragging previews immediately without marking dirty or activating hardware control yet.
        f.drag(Drag::Curve, 0.55, 0.55, true);
        f.drag(Drag::Curve, 0.60, 0.45, false);
        assert_eq!(f.config.mode, 4);
        assert!(!f.is_active());
        assert!(!f.dirty);
        assert_ne!(f.channel().points, before);
        // Releasing commits the edited curve, activates control, and marks dirty for service sync.
        f.commit_drag();
        assert!(f.config.controlled.contains(&0));
        assert!(f.dirty);
        // Canceling mid-drag restores the pre-drag curve and profile without dirtying.
        f.select_mode(0);
        f.dirty = false;
        f.drag(Drag::Curve, 0.55, 0.70, true);
        f.drag(Drag::Curve, 0.55, 0.20, false);
        assert_eq!(f.config.mode, 4);
        assert!(!f.dirty);
        f.cancel_drag();
        assert_eq!(f.config.mode, 0);
        assert_eq!(f.channel().points, preset(0));
        assert!(!f.dirty);
    }
    #[test]
    fn preset_stays_fixed_for_sources_and_ramps_but_switches_on_curve_edit() {
        let mut f = Fans::default();
        f.select_mode(0);
        assert_eq!(f.config.mode, 0);
        assert!(f.config.all_active);
        f.drag(Drag::Rise, 0.5, 0., false);
        f.drag(Drag::Fall, 0.6, 0., false);
        f.commit_drag();
        f.toggle_source(1);
        assert_eq!(f.config.mode, 0);
        assert_eq!(f.channel().rise, 50);
        assert_eq!(f.channel().fall, 60);
        assert_eq!(f.channel().sources, [true, true, false]);
        // Unchecking the last remaining enabled source is blocked.
        f.toggle_source(0);
        assert_eq!(f.channel().sources, [false, true, false]);
        f.toggle_source(1);
        assert_eq!(f.channel().sources, [false, true, false]);
        // Curve edit jumps to Custom while keeping sources & ramp times.
        f.move_node(50, 50, false);
        assert_eq!(f.config.mode, 4);
        assert_eq!(f.channel().rise, 50);
        assert_eq!(f.channel().sources, [false, true, false]);
    }
    #[test]
    fn effective_temp_picks_highest_enabled_source() {
        assert_eq!(
            effective_temp([true, true, false], [Some(42.), Some(68.), Some(90.)]),
            Some((1, 68.))
        );
        assert_eq!(
            effective_temp([true, true, true], [Some(42.), Some(68.), Some(30.)]),
            Some((1, 68.))
        );
        assert_eq!(
            effective_temp([false, false, true], [Some(70.), Some(68.), Some(31.)]),
            Some((2, 31.))
        );
        assert_eq!(
            effective_temp([false, true, false], [Some(70.), None, Some(31.)]),
            None
        );
    }
    #[test]
    fn aio_pump_defaults_to_full_speed_and_keeps_cpu_only_source() {
        let headers = mdc_core::board::fan_headers("TX GAMING B860M WIFI").unwrap();
        let mut f = Fans::default();
        f.sync_headers(Some(headers));
        // Slot 6 is AIO Pump on TX GAMING B860M WIFI.
        assert_eq!(f.channel_at(6).points, preset(3));
        assert_eq!(f.channel_at(6).duty, 100);
        // Switching to Quiet preset lowers normal fans but keeps AIO Pump at 100%.
        f.select_mode(0);
        assert_eq!(f.channel_at(0).points, preset(0));
        assert_eq!(f.channel_at(6).points, preset(3));
        // Editing another fan's curve snapshots presets without lowering AIO Pump.
        f.selected = 0;
        f.move_node(50, 50, false);
        assert_eq!(f.config.mode, 4);
        assert_eq!(f.channel_at(6).points, preset(3));
        // AIO Pump ignores extra temperature source toggles.
        f.selected = 6;
        f.toggle_source(1);
        assert_eq!(f.channel_at(6).sources, [true, false, false]);
    }
    #[test]
    fn desktop_syncs_service_config_on_connect_without_overwriting_pending_edits() {
        let headers = mdc_core::board::fan_headers("TX GAMING B860M WIFI").unwrap();
        let mut f = Fans::default();
        let mut remote = FanConfig {
            mode: 0,
            all_active: true,
            ..Default::default()
        };
        remote.sync_headers(Some(headers));
        f.sync_from_service(Some(remote.clone()), Some(headers));
        assert_eq!(f.config, remote);
        assert!(!f.dirty);
        // Pending local edits are preserved until flushed to the service.
        f.select_mode(2);
        assert!(f.dirty);
        f.sync_from_service(Some(remote), Some(headers));
        assert_eq!(f.config.mode, 2);
    }
}
