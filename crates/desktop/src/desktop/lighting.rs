use super::*;
use mdc_core::rgb::TKL_KEYS;
use mdc_service::lighting::{
    CROSSFADE, DeviceStatus, Effect, GRADIENT, LightingConfig, Targets, load_config, scale,
    service_config_path,
};

fn device_status(status: DeviceStatus, fallback: &'static str) -> &'static str {
    match status {
        DeviceStatus::Unknown => fallback,
        DeviceStatus::Pending => "正在验证",
        DeviceStatus::Ready => "已连接",
        DeviceStatus::Unavailable => "未连接",
        DeviceStatus::Sent => "已发送",
        DeviceStatus::Verified => "已验证",
        DeviceStatus::Playing => "同步播放中",
        DeviceStatus::Failed => "未完成",
        DeviceStatus::Skipped => "本次已跳过",
        DeviceStatus::Stopped => "已停止发送",
    }
}
fn preview(effect: Effect, pos: f32, time: f32) -> u32 {
    if effect.mode == 5 {
        LINE
    } else {
        effect.hardware_color(pos, time)
    }
}
const EFFECTS: [(&str, &str); 7] = [
    ("恒亮", "solid"),
    ("呼吸", "pulse"),
    ("闪烁", "flash"),
    ("彩色循环", "cycle"),
    ("彩虹", "rainbow"),
    ("关闭", "off"),
    ("渐变", "gradient"),
];

fn effect_name(e: Effect) -> &'static str {
    match e.mode {
        GRADIENT => "沿灯珠渐变",
        CROSSFADE => "往返变色",
        mode => EFFECTS[mode].0,
    }
}
pub const SWATCH: [u32; 8] = [
    RED, 0xff8619, 0xffd400, 0x3ff5ae, 0x12e1ed, 0x4966ff, 0xbc43fe, 0xffffff,
];
const DEVICES: [&str; 3] = ["主板 ARGB", "CHERRY 键盘", "内存 RGB"];

type Paint = [Option<u32>; TKL_KEYS];
pub struct Lights {
    pub sync: [bool; 3],
    pub leds: u8,
    selection_changed: [bool; 3],
    connected: [bool; 3],
    visible: [bool; 3],
    header: u8,
    shared: Effect,
    local: Effect,
    edit_b: bool,
    per_key: bool,
    paint: Paint,
    undo: Vec<Paint>,
    synced_config: Option<LightingConfig>,
    pending_sync: Option<LightingConfig>,
    dirty: bool,
}
impl Default for Lights {
    fn default() -> Self {
        Self {
            sync: [false; 3],
            leds: 20,
            selection_changed: [false; 3],
            connected: [false; 3],
            visible: [true; 3],
            header: 0,
            shared: Effect::default(),
            local: Effect::default(),
            edit_b: false,
            per_key: false,
            paint: [None; 87],
            undo: Vec::new(),
            synced_config: None,
            pending_sync: None,
            dirty: false,
        }
    }
}
impl Lights {
    pub fn load() -> Self {
        let mut lights = Self::default();
        if let Some(cfg) = service_config_path().as_deref().and_then(load_config) {
            lights.apply_config(cfg);
        }
        lights
    }

    fn apply_config(&mut self, cfg: LightingConfig) {
        self.synced_config = Some(cfg);
        self.pending_sync = None;
        self.dirty = false;
        self.sync = [cfg.targets.strips, cfg.targets.keyboard, cfg.targets.memory];
        self.selection_changed = [true; 3];
        self.header = cfg.targets.header;
        if cfg.targets.leds > 0 {
            self.leds = cfg.targets.leds;
        }
        self.shared = cfg.effect;
        if self.sync[1] {
            self.per_key = false;
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.pending_sync = None;
    }

    pub fn expect_sync(&mut self, cfg: LightingConfig) {
        self.pending_sync = Some(cfg);
    }

    pub fn sync_from_service(&mut self, config: Option<LightingConfig>) {
        let Some(cfg) = config else {
            return;
        };
        if self.pending_sync == Some(cfg) {
            self.pending_sync = None;
            self.dirty = false;
            self.synced_config = Some(cfg);
            return;
        }
        if !self.dirty && self.synced_config != Some(cfg) {
            self.apply_config(cfg);
        }
    }

    pub fn sync_targets(&self) -> Targets {
        Targets {
            keyboard: self.sync[1],
            memory: self.sync[2],
            strips: self.sync[0],
            header: self.header,
            leds: self.leds,
        }
    }

    pub fn set_leds(&mut self, leds: u8) {
        self.leds = leds.clamp(1, 120);
        self.mark_dirty();
    }

    fn set_header(&mut self, header: u8) {
        self.header = header.min(3);
        self.mark_dirty();
    }
    pub fn update_device_selection(
        &mut self,
        page: Page,
        inventory: Option<&Result<Vec<mdc_core::probe::HidInterface>, String>>,
        states: [DeviceStatus; 3],
    ) {
        // Only the device-selection page may reconcile visibility and defaults.
        // Pending/failed replies during Apply describe the operation, not a new
        // selection: the effects page must keep its previews and request targets.
        if page == Page::Sync {
            self.refresh_devices(inventory, states);
        }
    }

    fn refresh_devices(
        &mut self,
        inventory: Option<&Result<Vec<mdc_core::probe::HidInterface>, String>>,
        states: [DeviceStatus; 3],
    ) {
        // Unknown/failed inventory is not proof of absence. Only hide CHERRY
        // after a successful enumeration explicitly reports no target device.
        if let Some(Ok(hid)) = inventory {
            self.connected[0] = hid.iter().any(|h| h.vid_pid == "0B05:19AF");
            self.connected[1] = hid.iter().any(|h| h.vid_pid == "046A:01BC");
            self.visible[1] = self.connected[1];
        }
        for (i, state) in states.into_iter().enumerate() {
            match state {
                DeviceStatus::Ready
                | DeviceStatus::Sent
                | DeviceStatus::Verified
                | DeviceStatus::Playing
                | DeviceStatus::Stopped => self.connected[i] = true,
                DeviceStatus::Unavailable | DeviceStatus::Failed => self.connected[i] = false,
                DeviceStatus::Unknown | DeviceStatus::Pending if i == 2 => {
                    self.connected[i] = false
                }
                _ => {}
            }
            // A later service reply can select newly verified memory, but must
            // never undo a device choice the user already made on this page.
            if !self.selection_changed[i] {
                self.sync[i] = self.connected[i];
            }
            if !self.visible[i] {
                self.sync[i] = false;
            }
        }
    }

    fn select_all(&mut self) {
        self.mark_dirty();
        let eligible = std::array::from_fn::<_, 3, _>(|i| self.visible[i] && self.connected[i]);
        let all = (0..3).filter(|&i| eligible[i]).all(|i| self.sync[i]);
        for (i, available) in eligible.into_iter().enumerate() {
            if self.visible[i] {
                self.selection_changed[i] = true;
            }
            self.sync[i] = available && !all;
        }
        if self.sync[1] {
            self.per_key = false;
        }
    }
    fn keyboard(&self) -> Effect {
        if self.sync[1] {
            self.shared
        } else {
            self.local
        }
    }
    fn detach(&mut self) {
        self.selection_changed[1] = true;
        if self.sync[1] {
            self.local = self.shared;
            if self.local.mode == GRADIENT {
                self.local.mode = CROSSFADE;
            }
            self.sync[1] = false;
            self.mark_dirty();
        }
    }
    fn edit(&mut self, keyboard: bool) -> &mut Effect {
        if keyboard {
            self.detach();
            &mut self.local
        } else {
            self.mark_dirty();
            &mut self.shared
        }
    }
    fn set_color(&mut self, keyboard: bool, color: u32) {
        let paint = keyboard && self.per_key;
        let edit_b = self.edit_b && !paint;
        let effect = self.edit(keyboard);
        if edit_b && effect.is_gradient() {
            effect.end_color = Some(color);
        } else {
            effect.color = color;
        }
        if !paint && matches!(effect.mode, 3..=5) {
            effect.mode = 0
        }
    }
    fn toggle(&mut self, i: usize) {
        self.selection_changed[i] = true;
        self.sync[i] = !self.sync[i];
        self.mark_dirty();
        if i == 1 && self.sync[i] {
            self.per_key = false
        }
    }
    fn paint(&mut self, keys: &[usize]) {
        self.undo.push(self.paint);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        if keys.is_empty() {
            self.paint = [None; 87]
        }
        for &key in keys {
            self.paint[key] = Some(self.local.color)
        }
    }
    fn key_color(&self, i: usize, pos: f32, t: f32) -> u32 {
        if self.per_key {
            self.paint[i].map_or(0x484950, |c| scale(c, self.local.brightness as f32 / 100.))
        } else if self.keyboard().keyboard_mode().is_none() {
            LINE
        } else {
            preview(self.keyboard(), pos, t)
        }
    }

    fn key_colors(&self) -> [u32; TKL_KEYS] {
        self.paint
            .map(|color| scale(color.unwrap_or(0), self.local.brightness as f32 / 100.))
    }
}

struct Key {
    label: &'static str,
    x: f32,
    y: f32,
    width: f32,
}
fn layout() -> Vec<Key> {
    let mut keys = Vec::with_capacity(87);
    let mut row = |y: f32, mut x: f32, labels: &'static str| {
        for label in labels.split_whitespace() {
            let width = match label {
                "Backspace" => 2.,
                "Tab" | "\\" => 1.5,
                "Caps" => 1.75,
                "Enter" => 2.25,
                "Shift" if x == 0. => 2.25,
                "Shift" => 2.75,
                "Space" => 6.25,
                "Ctrl" | "Alt" | "Win" | "Menu" | "Fn" => 1.25,
                _ => 1.,
            };
            keys.push(Key { label, x, y, width });
            x += width;
        }
    };
    row(0., 0., "Esc");
    row(0., 2., "F1 F2 F3 F4");
    row(0., 6.5, "F5 F6 F7 F8");
    row(0., 11., "F9 F10 F11 F12");
    row(0., 15.5, "PrtSc ScrLk Pause");
    row(1.45, 0., "~ 1 2 3 4 5 6 7 8 9 0 - = Backspace");
    row(1.45, 15.5, "Ins Home PgUp");
    row(2.45, 0., "Tab Q W E R T Y U I O P [ ] \\");
    row(2.45, 15.5, "Del End PgDn");
    row(3.45, 0., "Caps A S D F G H J K L ; ' Enter");
    row(4.45, 0., "Shift Z X C V B N M , . / Shift");
    row(4.45, 16.5, "↑");
    row(5.45, 0., "Ctrl Win Alt Space Alt Fn Menu Ctrl");
    row(5.45, 15.5, "← ↓ →");
    keys
}

impl Desktop {
    pub fn edit_effect(&mut self) -> &mut Effect {
        self.lights.edit(self.page == Page::Keyboard)
    }
    pub fn set_color(&mut self, color: u32) {
        self.lights.set_color(self.page == Page::Keyboard, color);
    }
    pub fn mini_keyboard(&self, w: f32, t: f32) -> Div {
        let unit = w / 19.7;
        let mut kb = div()
            .relative()
            .w(px(w))
            .h(px(unit * 7.6))
            .rounded(px(4.))
            .bg(rgb(0x161619))
            .border_1()
            .border_color(rgb(0x55555c));
        for (i, key) in layout().iter().enumerate() {
            let color = self.lights.key_color(i, key.x / 19., t);
            kb = kb.child(
                div()
                    .absolute()
                    .left(px((key.x + 0.5) * unit))
                    .top(px((key.y + 0.5) * unit))
                    .w(px(unit * key.width - 1.))
                    .h(px(unit - 1.))
                    .border_1()
                    .border_color(rgb(scale(color, 0.78)))
                    .rounded(px(1.)),
            );
        }
        kb
    }
    fn device(&self, i: usize, w: f32, t: f32) -> Div {
        let art = row().justify_center().h(px(w)).w_full();
        if i == 0 {
            art.child(self.board_art(w))
        } else if i == 1 {
            art.child(self.mini_keyboard(w * 1.55, t))
        } else {
            art.child(icon("ram", w * 0.7, MUTED))
        }
    }
    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        col().gap(px(20.)).child(page_title("灯效同步")).child(
            row()
                .child(tab("同步设备", self.page == Page::Sync, cx, |s| {
                    s.page = Page::Sync
                }))
                .child(tab("同步灯效", self.page == Page::Effects, cx, |s| {
                    s.page = Page::Effects
                }))
                .when(self.lights.visible[1], |d| {
                    d.child(tab("CHERRY 键盘", false, cx, |s| s.page = Page::Keyboard))
                }),
        )
    }
    fn led(&self, device: usize, t: f32) -> Div {
        let e = self.lights.shared;
        let mut strip = row().w_full().h(px(if e.is_gradient() { 8. } else { 3. }));
        let count = match device {
            1 if e.keyboard_mode().is_none() => return strip.bg(rgb(LINE)),
            2 if !e.supports_memory() => return strip.bg(rgb(LINE)),
            0 if e.mode == GRADIENT => self.lights.leds as usize,
            2 if matches!(e.mode, 4 | GRADIENT) => self
                .data
                .system()
                .and_then(|sys| sys.memory_rgb)
                .map_or(1, |m| m.leds as usize),
            _ if e.mode == 4 => 30,
            _ => 1,
        };
        for i in 0..count {
            let color = preview(e, e.led_position(i, count), t);
            strip = strip.child(div().flex_1().h_full().bg(rgb(color)));
        }
        strip
    }
    pub fn sync(&self, w: f32, cx: &mut Context<Self>) -> Div {
        let l = &self.lights;
        let count = l.sync.iter().filter(|b| **b).count();
        let total = l.visible.iter().filter(|b| **b).count();
        let all = (0..3)
            .filter(|&i| l.visible[i] && l.connected[i])
            .all(|i| l.sync[i]);
        let mut cards = row().gap(px(16.));
        let memory = self.data.system().and_then(|sys| sys.memory_rgb);
        let models = [
            self.data.board_name(),
            "CHERRY MX 1.1 TKL",
            memory.map_or("未匹配内存配置", |m| m.name),
        ];
        let status = [
            if self.data.lighting_busy() {
                "服务占用"
            } else {
                self.data.hid("0B05:19AF")
            },
            self.data.hid("046A:01BC"),
            if self.data.lighting_busy() {
                "服务占用"
            } else if self.data.system().is_none() {
                "待检测"
            } else if memory.is_some() {
                if self.data.service_running() {
                    "待检测"
                } else {
                    "服务未运行"
                }
            } else {
                "未适配"
            },
        ];
        let status = std::array::from_fn::<_, 3, _>(|i| {
            device_status(self.data.lighting_devices[i], status[i])
        });
        for i in 0..DEVICES.len() {
            if !l.visible[i] {
                continue;
            }
            let checked = l.sync[i];
            cards = cards.child(
                tap(("device", i), cx, move |s| s.lights.toggle(i))
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .items_center()
                    .bg(rgb(PANEL))
                    .child(
                        row()
                            .p(px(15.))
                            .gap(px(9.))
                            .w_full()
                            .child(
                                row()
                                    .justify_center()
                                    .size(px(17.))
                                    .border_1()
                                    .border_color(rgb(MUTED))
                                    .rounded(px(2.))
                                    .when(checked, |d| {
                                        d.bg(rgb(0xb4142b))
                                            .border_color(rgb(RED))
                                            .child(icon("check", 14., TEXT))
                                    }),
                            )
                            .child(label(format!("{} · {}", DEVICES[i], status[i]), 13., MUTED)),
                    )
                    .child(self.device(i, (w * 0.14).min(154.), 0.))
                    .child(div().my(px(22.)).child(label(
                        models[i].to_owned(),
                        if w < 950. { 12. } else { 15. },
                        TEXT,
                    )))
                    .child(if checked {
                        self.led(i, 0.)
                    } else {
                        div().w_full().h(px(3.)).bg(rgb(LINE))
                    }),
            );
        }
        col()
            .gap(px(28.))
            .child(self.tabs(cx))
            .child(
                row()
                    .justify_between()
                    .child(heading("选择同步设备"))
                    .child(label(format!("已选 {count} / {total}"), 14., MUTED)),
            )
            .child(
                row()
                    .justify_between()
                    .child(btn(
                        if all && count > 0 { "取消全选" } else { "全选" },
                        cx,
                        move |s| {
                            s.lights.select_all();
                        },
                    ))
                    .child(link("设置同步灯效", cx, |s| s.page = Page::Effects)),
            )
            .child(cards)
            .when(self.data.lighting_busy(), |d| {
                d.child(div().text_color(rgb(0xffc48a)).text_size(px(14.)).child(
                    "LightingService 正在运行。请先暂停该服务再控制主板 ARGB 和内存，键盘可独立应用。",
                ))
            })
            .child(
                row()
                    .p(px(18.))
                    .bg(rgb(PANEL))
                    .gap(px(14.))
                    .child(icon("ram", 26., MUTED))
                    .child(label("内存 RGB", 15., TEXT))
                    .child(label("支持恒亮、呼吸、闪烁、彩色循环、彩虹、双色渐变和关闭。服务会验证 SMBus 控制器和内存固件。", 13., MUTED)),
            )
            .child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("同步灯效"))
                    .child(label(
                        format!(
                            "{} · 亮度 {}%",
                            effect_name(l.shared), l.shared.brightness
                        ),
                        14.,
                        MUTED,
                    ))
                    .child(link("调整灯效", cx, |s| s.page = Page::Effects)),
            )
            .when(l.visible[1], |d| d.child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("CHERRY MX 1.1 TKL"))
                    .child(label(
                        if l.sync[1] {
                            "跟随同步灯效"
                        } else {
                            "使用独立配色"
                        },
                        14.,
                        MUTED,
                    ))
                    .child(link("键盘设置", cx, |s| s.page = Page::Keyboard)),
            ))
    }

    fn modes(&self, e: Effect, cx: &mut Context<Self>) -> Div {
        let mut modes = row().w_full().gap(px(3.));
        for i in [0, 1, 2, 3, 4, GRADIENT, 5] {
            let (name, glyph) = EFFECTS[i];
            if self.page == Page::Keyboard && i == 2 {
                continue;
            }
            let mode = if i == GRADIENT
                && (self.page == Page::Keyboard
                    || self.lights.sync == [false, true, false]
                    || e.mode == CROSSFADE)
            {
                CROSSFADE
            } else {
                i
            };
            let selected = e.mode == mode;
            modes = modes.child(
                tap(("effect", i), cx, move |s| {
                    s.lights.edit_b = false;
                    s.edit_effect().mode = mode;
                })
                .flex_1()
                .h(px(101.))
                .gap(px(12.))
                .flex_col()
                .justify_center()
                .child(icon(glyph, 36., if selected { RED } else { MUTED }))
                .child(label(name, 13., if selected { RED_LIGHT } else { MUTED })),
            );
        }
        modes
    }
    fn gradient_controls(&self, e: Effect, cx: &mut Context<Self>) -> Div {
        let mut controls = col().gap(px(10.));
        if self.page != Page::Keyboard {
            let mut options = row().gap(px(6.));
            for (mode, name) in [(GRADIENT, "沿灯珠渐变"), (CROSSFADE, "往返变色")] {
                options = options.child(
                    btn(name, cx, move |s| s.edit_effect().mode = mode)
                        .flex_1()
                        .when(e.mode == mode, |d| {
                            d.border_color(rgb(RED)).text_color(rgb(RED_LIGHT))
                        }),
                );
            }
            controls = controls.child(options);
        }
        let mut ends = row().gap(px(6.));
        for (is_b, name, color) in [(false, "颜色 A", e.color), (true, "颜色 B", e.color_b())] {
            ends = ends.child(
                tap(name, cx, move |s| s.lights.edit_b = is_b)
                    .flex_1()
                    .justify_center()
                    .gap(px(8.))
                    .h(px(34.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(if is_b == self.lights.edit_b {
                        RED
                    } else {
                        LINE
                    }))
                    .child(div().w(px(36.)).h(px(16.)).rounded(px(2.)).bg(rgb(color)))
                    .child(label(name, 13., TEXT)),
            );
        }
        controls.child(ends).child(
            div()
                .h(px(6.))
                .rounded(px(3.))
                .bg(gradient(e.color, e.color_b())),
        )
    }

    fn inspector(&self, e: Effect, painting: bool, cx: &mut Context<Self>) -> Div {
        let show_gradient = !painting && e.is_gradient();
        let color = if show_gradient && self.lights.edit_b {
            e.color_b()
        } else {
            e.color
        };
        let mut colors = row().justify_between();
        for (i, c) in SWATCH.into_iter().enumerate() {
            colors = colors.child(
                tap(("swatch", i), cx, move |s| s.set_color(c))
                    .justify_center()
                    .size(px(26.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if color == c { TEXT } else { LINE }))
                    .child(div().size(px(20.)).rounded(px(2.)).bg(rgb(c))),
            );
        }
        let mut panel = col()
            .w(px(308.))
            .gap(px(16.))
            .child(
                row()
                    .justify_between()
                    .child(heading("灯效设置"))
                    .child(link("恢复默认值", cx, |s| {
                        s.lights.edit_b = false;
                        *s.edit_effect() = Effect::default();
                        if s.page == Page::Keyboard {
                            s.lights.paint = [None; 87];
                            s.lights.per_key = false;
                            s.lights.undo.clear();
                        }
                    })),
            )
            .when(show_gradient, |panel| {
                panel.child(self.gradient_controls(e, cx))
            })
            .child(colors)
            .child(
                tap("custom-color", cx, move |s| {
                    s.picker = Some(picker::Picker::new(color, s.palette))
                })
                .gap(px(12.))
                .h(px(34.))
                .px(px(8.))
                .border_1()
                .border_color(rgb(LINE))
                .child(div().w(px(42.)).h(px(17.)).bg(rgb(color)))
                .child(format!("#{color:06X}"))
                .child(div().flex_1())
                .child(label("自定义颜色", 13., MUTED))
                .child(icon("go", 12., MUTED)),
            );
        if e.mode != 5 || painting {
            panel = panel.child(slider(
                "亮度",
                Drag::Brightness,
                e.brightness,
                format!("{}%", e.brightness),
                cx,
            ));
        }
        if !painting && e.animated() {
            panel = panel.child(slider(
                "速度",
                Drag::Speed,
                e.speed,
                format!("{}%", e.speed),
                cx,
            ));
        }
        let running = self.data.lighting_running;
        if self.page != Page::Keyboard {
            let targets = self.lights.sync_targets();
            if targets.strips {
                let mut headers = row().gap(px(6.));
                for (i, name) in ["全部", "1", "2", "3"].into_iter().enumerate() {
                    headers = headers.child(
                        btn(name, cx, move |s| s.lights.set_header(i as u8))
                            .when(self.lights.header == i as u8, |d| {
                                d.border_color(rgb(RED)).text_color(rgb(RED_LIGHT))
                            }),
                    );
                }
                panel = panel
                    .child(label("ARGB 接针", 13., MUTED))
                    .child(headers)
                    .child(slider(
                        "每路灯珠数",
                        Drag::StripLength,
                        ((targets.leds - 1) as f32 * 100. / 119.).round() as u8,
                        targets.leds.to_string(),
                        cx,
                    ));
            }
            if targets.memory {
                let hint = if !e.supports_memory() {
                    "内存不支持此灯效，本次将跳过"
                } else {
                    "内存调色需要服务和 PawnIO，无需开启主板监控"
                };
                panel = panel.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .child(hint.to_owned()),
                );
            }
            panel = panel
                .child(btn(
                    if !self.data.service_running() {
                        "前往服务设置"
                    } else if running {
                        "停止发送"
                    } else {
                        "应用到设备"
                    },
                    cx,
                    move |s| {
                        if !s.data.service_running() {
                            s.page = Page::Settings;
                        } else if !s.smoke && s.data.apply_sync_lighting(targets, e) {
                            s.lights.expect_sync(LightingConfig {
                                targets,
                                effect: e.normalized(),
                            });
                        }
                    },
                ))
                .when(self.data.lighting_config_save_failed, |d| {
                    d.child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(12.))
                            .text_color(rgb(0xffc48a))
                            .child("灯效配置未保存到磁盘，重启服务后可能恢复旧配置。"),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(if self.data.lighting_note.is_empty() {
                            if (targets.strips || targets.memory) && self.data.lighting_busy() {
                                "LightingService 正在运行，主板和内存将跳过。".to_owned()
                            } else if targets.keyboard && e.keyboard_mode().is_none() {
                                "CHERRY 不支持此灯效，应用时将跳过键盘。".to_owned()
                            } else {
                                "退出桌面或重启服务后会自动应用已保存的灯效。".to_owned()
                            }
                        } else {
                            self.data.lighting_note.clone()
                        }),
                );
        }
        panel
    }
    fn animation(&self, e: Effect, win: &Window) -> f32 {
        if self.picker.is_none() && e.animated() && win.is_window_active() {
            win.request_animation_frame();
        }
        self.started.elapsed().as_secs_f32()
    }

    pub fn effects(&self, w: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let e = self.lights.shared;
        let t = self.animation(e, window);
        let mut previews = row().gap(px(10.));
        for (i, kind) in DEVICES.iter().enumerate() {
            if self.lights.sync[i] {
                previews = previews.child(
                    col()
                        .flex_1()
                        .gap(px(14.))
                        .items_center()
                        .pt(px(15.))
                        .bg(rgb(PANEL))
                        .child(self.device(i, ((w - 368.) / 6.).min(110.), t))
                        .child(label(
                            if i == 1 && e.keyboard_mode().is_none() {
                                "CHERRY · 跳过"
                            } else {
                                *kind
                            },
                            13.,
                            MUTED,
                        ))
                        .child(self.led(i, t)),
                );
            }
        }
        if !self.lights.sync.contains(&true) {
            previews = previews.child(label("尚未选择同步设备", 14., DIM));
        }
        let left = col()
            .flex_1()
            .gap(px(25.))
            .child(heading("基本灯效"))
            .child(self.modes(e, cx))
            .child(
                row()
                    .justify_between()
                    .child(heading("同步预览"))
                    .child(link("选择设备", cx, |s| s.page = Page::Sync)),
            )
            .child(previews)
            .when(e.is_gradient(), |d| {
                d.child(div().text_size(px(13.)).text_color(rgb(MUTED)).child(
                    if e.mode == GRADIENT {
                        "每路灯珠从 A 排到 B，只有一颗时显示 A。CHERRY 仅支持整盘往返变色。"
                    } else {
                        "整组灯光从 A 渐变到 B，再回到 A。速度控制往返周期。"
                    },
                ))
            });
        col().gap(px(37.)).child(self.tabs(cx)).child(
            row()
                .items_start()
                .gap(px(30.))
                .child(left)
                .child(self.inspector(e, false, cx)),
        )
    }

    pub fn keyboard(&self, w: f32, h: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let l = &self.lights;
        let e = l.keyboard();
        let t = if l.per_key {
            0.
        } else {
            self.animation(e, window)
        };
        let pitch = ((w - 62.) / 18.5).min((h - 472.) / 6.45).clamp(32., 54.);
        let mut kb = div()
            .relative()
            .w(px(pitch * 18.5 + 40.))
            .h(px(pitch * 6.45 + 38.))
            .bg(rgb(0x202125))
            .border_1()
            .border_color(rgb(0x55565c))
            .rounded(px(10.));
        for (i, k) in layout().into_iter().enumerate() {
            let color = l.key_color(i, k.x / 20., t);
            // Keep legends legible even when the LED is dark or turned off.
            let ink = scale(color, 0.55) + 0x717171;
            let key = row()
                .justify_center()
                .absolute()
                .left(px(20. + pitch * k.x))
                .top(px(18. + pitch * k.y))
                .w(px(pitch * k.width - 4.))
                .h(px(pitch - 4.))
                .rounded(px(5.))
                .bg(gradient(0x242428, 0x121216))
                .border_1()
                .border_color(rgb(color))
                .border_b_2()
                .child(label(
                    if k.label == "Space" { "" } else { k.label },
                    if k.label.len() > 3 { 10. } else { 12. },
                    ink,
                ));
            if l.per_key {
                kb = kb.child(
                    key.id(("key", i))
                        .cursor_pointer()
                        .hover(|d| d.border_color(rgb(TEXT)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.lights.paint(&[i]);
                            cx.notify()
                        })),
                );
            } else {
                kb = kb.child(key);
            }
        }
        kb = kb.child(
            div()
                .absolute()
                .left(px(pitch * 15.5 + 24.))
                .top(px(pitch * 3.7 + 17.))
                .child(bold("•  CHERRY", 12.)),
        );
        let running = self.data.lighting_running;
        let mut actions = row().justify_between().child(heading(if l.per_key {
            "逐键配色"
        } else {
            "基本灯效"
        }));
        if l.per_key || running || e.keyboard_mode().is_some() {
            actions = actions.child(
                btn(
                    if !self.data.service_running() {
                        "前往服务设置"
                    } else if running {
                        "停止发送"
                    } else {
                        "应用到键盘"
                    },
                    cx,
                    move |s| {
                        if !s.data.service_running() {
                            s.page = Page::Settings;
                        } else if !s.smoke {
                            if s.lights.per_key {
                                s.data.apply_keys(s.lights.key_colors());
                            } else {
                                s.data.apply_device_lighting(
                                    Targets {
                                        keyboard: true,
                                        memory: false,
                                        strips: false,
                                        header: 0,
                                        leds: 0,
                                    },
                                    e,
                                );
                            }
                        }
                    },
                )
                .border_color(rgb(RED)),
            );
        }
        let mut left = col().flex_1().gap(px(16.)).child(actions);
        if l.per_key {
            left = left
                .child(label(
                    format!(
                        "已上色 {} / 87 键 · 选择颜色后点击键帽",
                        l.paint.iter().flatten().count()
                    ),
                    13.,
                    MUTED,
                ))
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(btn("WASD", cx, |s| {
                            s.lights.paint(&group_keys(&["W", "A", "S", "D"]))
                        }))
                        .child(btn("方向键", cx, |s| {
                            s.lights.paint(&group_keys(&["↑", "↓", "←", "→"]))
                        }))
                        .child(btn("全部", cx, |s| {
                            s.lights.paint(&(0..87).collect::<Vec<_>>())
                        }))
                        .child(btn("撤销", cx, |s| {
                            if let Some(p) = s.lights.undo.pop() {
                                s.lights.paint = p
                            }
                        }))
                        .child(btn("清空", cx, |s| s.lights.paint(&[]))),
                )
                .when(!self.data.lighting_note.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child(self.data.lighting_note.clone()),
                    )
                });
        } else {
            let hint = if !running && e.keyboard_mode().is_none() {
                "键盘不支持当前同步灯效。选择渐变可使用整盘往返变色。"
            } else if !self.data.lighting_note.is_empty() {
                &self.data.lighting_note
            } else if l.sync[1] {
                "跟随同步灯效，编辑后切换为独立预览。"
            } else {
                "独立配色"
            };
            left = left.child(self.modes(e, cx)).child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(MUTED))
                    .child(hint.to_owned()),
            );
        }
        col()
            .gap(px(21.))
            .child(
                row()
                    .justify_between()
                    .child(page_title("CHERRY MX 1.1 TKL"))
                    .child(
                        row()
                            .gap(px(19.))
                            .child(link("同步设备", cx, |s| s.page = Page::Sync))
                            .child(
                                tap("follow", cx, |s| s.lights.toggle(1))
                                    .gap(px(10.))
                                    .child("参与灯效同步")
                                    .child(
                                        row()
                                            .w(px(43.))
                                            .h(px(21.))
                                            .px(px(3.))
                                            .bg(rgb(LINE))
                                            .rounded(px(3.))
                                            .when(l.sync[1], |d| d.justify_end())
                                            .child(
                                                div()
                                                    .size(px(15.))
                                                    .rounded(px(2.))
                                                    .bg(rgb(if l.sync[1] { RED } else { DIM })),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                row()
                    .child(tab("整盘灯效", !l.per_key, cx, |s| {
                        s.lights.per_key = false
                    }))
                    .child(tab("逐键配色", l.per_key, cx, |s| {
                        s.lights.detach();
                        s.lights.per_key = true;
                    }))
                    .child(div().flex_1())
                    .child(label(
                        format!("{} · HID 直连 · 87 键", self.data.hid("046A:01BC")),
                        13.,
                        DIM,
                    )),
            )
            .child(row().justify_center().py(px(7.)).child(kb))
            .child(
                row()
                    .items_start()
                    .gap(px(34.))
                    .pt(px(18.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(left)
                    .child(self.inspector(e, l.per_key, cx)),
            )
    }
}
fn group_keys(names: &[&str]) -> Vec<usize> {
    layout()
        .iter()
        .enumerate()
        .filter_map(|(i, k)| names.contains(&k.label).then_some(i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effects_keep_selected_devices_through_apply_and_service_replies() {
        let inventory = Ok(vec![mdc_core::probe::HidInterface {
            device: "Aura",
            vid_pid: "0B05:19AF".into(),
            usage_page: "0xFF72".into(),
            usage: "0x00A1".into(),
        }]);
        let ready = [
            DeviceStatus::Ready,
            DeviceStatus::Unavailable,
            DeviceStatus::Ready,
        ];
        let mut lights = Lights::default();
        lights.update_device_selection(Page::Sync, Some(&inventory), ready);
        assert_eq!(lights.sync, [true, false, true]);
        let selection = lights.sync;
        let visible = lights.visible;
        let connected = lights.connected;
        for state in [
            DeviceStatus::Pending,
            DeviceStatus::Unknown,
            DeviceStatus::Failed,
            DeviceStatus::Unavailable,
            DeviceStatus::Skipped,
            DeviceStatus::Verified,
        ] {
            // Even changed inventory cannot replace the previous page's choice.
            lights.update_device_selection(Page::Effects, Some(&Ok(vec![])), [state; 3]);
            assert_eq!(lights.sync, selection);
            assert_eq!(lights.visible, visible);
            assert_eq!(lights.connected, connected);
        }
        // Returning to device selection immediately uses the latest cached data.
        lights.update_device_selection(
            Page::Sync,
            Some(&inventory),
            [DeviceStatus::Unavailable; 3],
        );
        assert_eq!(lights.sync, [false; 3]);
        lights.update_device_selection(Page::Sync, Some(&inventory), ready);
        assert_eq!(lights.sync, selection);
        lights.toggle(2);
        lights.update_device_selection(Page::Effects, Some(&inventory), ready);
        lights.update_device_selection(Page::Sync, Some(&inventory), ready);
        assert_eq!(lights.sync, [true, false, false]);
    }
    #[test]
    fn service_results_replace_inventory_labels_and_missing_keyboards_are_unselected() {
        assert_eq!(
            device_status(DeviceStatus::Verified, "待服务验证"),
            "已验证"
        );
        assert_eq!(device_status(DeviceStatus::Failed, "已连接"), "未完成");
        assert_eq!(
            device_status(DeviceStatus::Unknown, "待服务验证"),
            "待服务验证"
        );
        let inventory = Ok(vec![mdc_core::probe::HidInterface {
            device: "Aura",
            vid_pid: "0B05:19AF".into(),
            usage_page: "0xFF72".into(),
            usage: "0x00A1".into(),
        }]);
        let mut lights = Lights::default();
        lights.refresh_devices(Some(&inventory), [DeviceStatus::Unknown; 3]);
        assert_eq!(lights.sync, [true, false, false]);
        assert_eq!(lights.visible, [true, false, true]);
        let states = [
            DeviceStatus::Ready,
            DeviceStatus::Unavailable,
            DeviceStatus::Ready,
        ];
        lights.toggle(0);
        lights.refresh_devices(Some(&inventory), states);
        assert_eq!(lights.sync, [false, false, true]);
        lights.toggle(0);
        lights.refresh_devices(Some(&inventory), states);
        assert_eq!(lights.sync, [true, false, true]);
        assert_eq!(device_status(states[2], "待检测"), "已连接");
        lights.toggle(2);
        lights.refresh_devices(Some(&inventory), states);
        assert_eq!(lights.sync, [true, false, false]);
        lights.select_all();
        assert_eq!(lights.sync, [true, false, true]);
        lights.select_all();
        lights.refresh_devices(Some(&inventory), states);
        assert_eq!(lights.sync, [false; 3]);
    }
    #[test]
    fn solid_default_has_no_animation_or_dimming() {
        let e = Effect::default();
        assert!(!e.animated());
        assert_eq!(e.hardware_color(0., 0.), 0xff4400);
        assert_eq!(e.hardware_color(1., 65.), 0xff4400);
        assert_eq!(Lights::default().sync, [false; 3]);
    }

    #[test]
    fn unknown_detection_stays_visible_but_is_never_selected_by_default() {
        let mut lights = Lights::default();
        lights.refresh_devices(
            Some(&Err("enumeration failed".into())),
            [DeviceStatus::Unknown; 3],
        );
        assert_eq!(lights.visible, [true; 3]);
        assert_eq!(lights.sync, [false; 3]);
        lights.select_all();
        assert_eq!(lights.sync, [false; 3]);
        lights.refresh_devices(Some(&Ok(vec![])), [DeviceStatus::Unknown; 3]);
        assert!(!lights.visible[1]);
        assert!(!lights.sync[1]);
    }
    #[test]
    fn gradient_endpoints_are_independent_and_keyboard_edits_are_local() {
        let mut lights = Lights::default();
        lights.sync[1] = true;
        lights.shared.mode = GRADIENT;
        lights.set_color(false, 0x112233);
        lights.edit_b = true;
        lights.set_color(false, 0xaabbcc);
        assert_eq!(lights.shared.mode, GRADIENT);
        assert_eq!(preview(lights.shared, 0., 0.), 0x112233);
        assert_eq!(preview(lights.shared, 1., 0.), 0xaabbcc);
        assert_eq!(lights.key_color(0, 0., 0.), LINE);
        lights.set_color(true, 0x445566);
        assert_eq!(lights.keyboard().mode, CROSSFADE);
        assert_eq!(lights.keyboard().color_b(), 0x445566);
        assert_eq!(lights.shared.color_b(), 0xaabbcc);
        lights.per_key = true;
        lights.set_color(true, 0xffffff);
        lights.paint(&[0]);
        assert_eq!(lights.paint[0], Some(0xffffff));
        assert_eq!(lights.keyboard().color_b(), 0x445566);
    }
    #[test]
    fn per_key_canvas_scales_painted_keys_and_turns_the_rest_off() {
        let mut lights = Lights::default();
        lights.detach();
        lights.per_key = true;
        lights.local.brightness = 50;
        lights.local.color = 0x804020;
        let wasd = group_keys(&["W", "A", "S", "D"]);
        assert_eq!(wasd, [35, 51, 52, 53]);
        assert_eq!(group_keys(&["↑", "←", "↓", "→"]), [75, 84, 85, 86]);
        lights.paint(&wasd);
        let colors = lights.key_colors();
        for (i, color) in colors.into_iter().enumerate() {
            assert_eq!(color, if wasd.contains(&i) { 0x402010 } else { 0 });
        }
        lights.paint(&[]);
        assert_eq!(lights.key_colors(), [0; TKL_KEYS]);
    }

    #[test]
    fn tkl_is_complete() {
        let keys = layout();
        assert_eq!(keys.len(), 87);
        assert!(keys.iter().all(|k| k.x + k.width <= 18.5));
        assert_eq!(group_keys(&["W", "A", "S", "D"]).len(), 4);
    }
    #[test]
    fn custom_edits_do_not_overwrite_sync() {
        let mut lights = Lights::default();
        lights.sync[1] = true;
        lights.shared.color = 0x123456;
        lights.detach();
        lights.paint(&[2]);
        assert!(!lights.sync[1]);
        assert_eq!(lights.paint[2], Some(0x123456));
        assert_eq!(lights.undo[0][2], None);
    }

    #[test]
    fn service_config_hydrates_once_and_confirms_dirty_only_on_matching_sync() {
        let cfg = LightingConfig {
            targets: Targets {
                keyboard: false,
                memory: true,
                strips: true,
                header: 2,
                leds: 30,
            },
            effect: Effect {
                mode: CROSSFADE,
                color: 0x00b8ff,
                end_color: Some(0xff4400),
                brightness: 75,
                speed: 40,
            },
        };
        let mut lights = Lights::default();
        lights.sync_from_service(Some(cfg));
        assert_eq!(lights.sync, [true, false, true]);
        assert_eq!(lights.header, 2);
        assert_eq!(lights.leds, 30);
        assert_eq!(lights.shared, cfg.effect);

        // Local edits must survive subsequent status polls carrying the old saved config.
        lights.set_color(false, 0x112233);
        lights.set_leds(42);
        lights.sync_from_service(Some(cfg));
        assert_eq!(lights.shared.color, 0x112233);
        assert_eq!(lights.leds, 42);

        // Queueing a sync apply keeps dirty=true until the service echoes the matching config.
        // A stale poll or rejected apply (old config) must not clear dirty or revert edits.
        let expected = LightingConfig {
            targets: lights.sync_targets(),
            effect: lights.shared.normalized(),
        };
        lights.expect_sync(expected);
        lights.sync_from_service(Some(cfg));
        assert!(lights.dirty);
        assert_eq!(lights.shared.color, 0x112233);
        assert_eq!(lights.leds, 42);

        // Another local edit before service confirmation invalidates pending_sync so the
        // older in-flight reply still cannot clear dirty.
        lights.set_color(false, 0x223344);
        lights.sync_from_service(Some(expected));
        assert!(lights.dirty);
        assert_eq!(lights.shared.color, 0x223344);

        // Once the matching sync config is confirmed by the service, dirty clears.
        let latest = LightingConfig {
            targets: lights.sync_targets(),
            effect: lights.shared.normalized(),
        };
        lights.expect_sync(latest);
        lights.sync_from_service(Some(latest));
        assert!(!lights.dirty);
        assert_eq!(lights.synced_config, Some(latest));

        // Keyboard-only sync config (leds = 0) must keep a valid non-zero strip length.
        let kb_only = LightingConfig {
            targets: Targets {
                keyboard: true,
                memory: false,
                strips: false,
                header: 0,
                leds: 0,
            },
            effect: Effect::default(),
        };
        lights.sync_from_service(Some(kb_only));
        assert_eq!(lights.sync, [false, true, false]);
        assert_eq!(lights.leds, 42);
    }
}
