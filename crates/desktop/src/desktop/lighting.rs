use super::*;
use picker::hsv;
const EFFECTS: [(&str, &str); 6] = [
    ("恒亮", "solid"),
    ("呼吸", "pulse"),
    ("闪烁", "flash"),
    ("彩色循环", "cycle"),
    ("彩虹", "rainbow"),
    ("关闭", "off"),
];
pub const SWATCH: [u32; 8] = [
    RED, 0xff8619, 0xffd400, 0x3ff5ae, 0x12e1ed, 0x4966ff, 0xbc43fe, 0xffffff,
];
const DEVICES: [&str; 4] = ["主板", "内存", "灯带", "键盘"];

#[derive(Clone, Copy)]
pub struct Effect {
    mode: usize,
    pub color: u32,
    pub brightness: u8,
    pub speed: u8,
}
impl Default for Effect {
    fn default() -> Self {
        Self {
            mode: 4,
            color: RED,
            brightness: 85,
            speed: 50,
        }
    }
}
impl Effect {
    pub(super) fn hardware_color(self, pos: f32, secs: f32) -> u32 {
        if self.mode == 5 {
            0
        } else {
            self.lit(pos, secs)
        }
    }
    fn lit(self, pos: f32, secs: f32) -> u32 {
        let phase = (secs / (5. - self.speed as f32 * 0.046)).fract();
        let color = match self.mode {
            3 => hsv(phase * 360., 0.94, 1.),
            4 => hsv((phase + pos) * 360., 0.9, 1.),
            5 => return LINE,
            _ => self.color,
        };
        let intensity = match self.mode {
            1 => 0.57 + 0.43 * (phase * std::f32::consts::TAU).sin(),
            2 if phase > 0.5 => 0.04,
            _ => 1.,
        };
        scale(color, intensity * self.brightness as f32 / 100.)
    }
}
fn scale(color: u32, p: f32) -> u32 {
    [16, 8, 0]
        .into_iter()
        .map(|shift| ((((color >> shift) & 255u32) as f32 * p) as u32) << shift)
        .sum()
}
type Paint = [Option<u32>; 87];
pub struct Lights {
    pub sync: [bool; 4],
    aura: Effect,
    local: Effect,
    per_key: bool,
    paint: Paint,
    undo: Vec<Paint>,
}
impl Default for Lights {
    fn default() -> Self {
        Self {
            sync: [true; 4],
            aura: Effect::default(),
            local: Effect::default(),
            per_key: false,
            paint: [None; 87],
            undo: Vec::new(),
        }
    }
}
impl Lights {
    fn keyboard(&self) -> Effect {
        if self.sync[3] { self.aura } else { self.local }
    }
    fn detach(&mut self) {
        if self.sync[3] {
            self.local = self.aura;
            self.sync[3] = false;
        }
    }
    fn toggle(&mut self, i: usize) {
        self.sync[i] = !self.sync[i];
        if i == 3 && self.sync[i] {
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
        } else {
            self.keyboard().lit(pos, t)
        }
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
        if self.page == Page::Keyboard {
            self.lights.detach();
            &mut self.lights.local
        } else {
            &mut self.lights.aura
        }
    }
    pub fn set_color(&mut self, color: u32) {
        let paint = self.page == Page::Keyboard && self.lights.per_key;
        let effect = self.edit_effect();
        effect.color = color;
        if !paint && effect.mode >= 3 {
            effect.mode = 0
        }
    }
    pub fn mini_keyboard(&self, w: f32) -> Div {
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
            let color = self.lights.key_color(i, key.x / 19., 0.);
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
    fn device(&self, i: usize, w: f32) -> Div {
        let mut art = row().justify_center().h(px(w)).w_full();
        art = match i {
            0 => art.child(self.board_art(w)),
            1 => art.child(icon("ram", w * 0.71, MUTED)),
            2 => art.child(icon("strip", w * 0.65, MUTED)),
            _ => art.child(self.mini_keyboard(w * 1.24)),
        };
        art
    }
    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        col()
            .gap(px(30.))
            .child(bold("灯效 & Aura Sync", 29.))
            .child(
                row()
                    .child(tab("同步设备", self.page == Page::Sync, cx, |s| {
                        s.page = Page::Sync
                    }))
                    .child(tab("Aura 灯效", self.page == Page::Effects, cx, |s| {
                        s.page = Page::Effects
                    }))
                    .child(tab("CHERRY 键盘", false, cx, |s| s.page = Page::Keyboard)),
            )
    }
    fn led(&self, t: f32) -> Div {
        let mut strip = row().w_full().h(px(3.));
        for i in 0..30 {
            strip = strip.child(
                div()
                    .flex_1()
                    .h_full()
                    .bg(rgb(self.lights.aura.lit(i as f32 / 30., t))),
            )
        }
        strip
    }
    pub fn sync(&self, w: f32, cx: &mut Context<Self>) -> Div {
        let l = &self.lights;
        let count = l.sync.iter().filter(|b| **b).count();
        let mut cards = row().gap(px(16.));
        let models = [
            self.data.board_name(),
            "系统内存",
            "Addressable LED Strip",
            "CHERRY MX 1.1 TKL",
        ];
        let status = [
            self.data.hid("0B05:19AF"),
            "预览",
            "预览",
            self.data.hid("046A:01BC"),
        ];
        for i in 0..4 {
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
                                        d.bg(rgb(TEXT)).child(icon("check", 14., BG))
                                    }),
                            )
                            .child(label(format!("{} · {}", DEVICES[i], status[i]), 13., MUTED)),
                    )
                    .child(self.device(i, (w * 0.14).min(154.)))
                    .child(div().my(px(22.)).child(label(
                        models[i].to_owned(),
                        if w < 950. { 12. } else { 15. },
                        TEXT,
                    )))
                    .child(if checked {
                        self.led(0.)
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
                    .child(label(format!("已选 {count} / 4"), 14., MUTED)),
            )
            .child(
                row()
                    .justify_between()
                    .child(btn(
                        if count == 4 { "取消全选" } else { "全选" },
                        cx,
                        move |s| {
                            s.lights.sync = [count != 4; 4];
                            if count != 4 {
                                s.lights.per_key = false;
                            }
                        },
                    ))
                    .child(link("设置同步灯效", cx, |s| s.page = Page::Effects)),
            )
            .child(cards)
            .child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("同步灯效"))
                    .child(label(
                        format!(
                            "{}    ·    亮度 {}%",
                            EFFECTS[l.aura.mode].0, l.aura.brightness
                        ),
                        14.,
                        MUTED,
                    ))
                    .child(link("调整灯效", cx, |s| s.page = Page::Effects)),
            )
            .child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("CHERRY MX 1.1 TKL"))
                    .child(label(
                        if l.sync[3] {
                            "跟随同步灯效"
                        } else {
                            "使用独立配色"
                        },
                        14.,
                        MUTED,
                    ))
                    .child(link("键盘设置", cx, |s| s.page = Page::Keyboard)),
            )
    }

    fn modes(&self, e: Effect, cx: &mut Context<Self>) -> Div {
        let mut modes = row().w_full().gap(px(3.));
        for (i, (name, glyph)) in EFFECTS.iter().copied().enumerate() {
            let color = if e.mode == i { CYAN } else { MUTED };
            modes = modes.child(
                tap(("effect", i), cx, move |s| s.edit_effect().mode = i)
                    .flex_1()
                    .h(px(101.))
                    .gap(px(12.))
                    .flex_col()
                    .justify_center()
                    .child(icon(glyph, 36., color))
                    .child(label(name, 13., color)),
            );
        }
        modes
    }
    fn inspector(&self, e: Effect, painting: bool, cx: &mut Context<Self>) -> Div {
        let mut colors = row().justify_between();
        for (i, c) in SWATCH.into_iter().enumerate() {
            colors = colors.child(
                tap(("swatch", i), cx, move |s| s.set_color(c))
                    .justify_center()
                    .size(px(26.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if e.color == c { TEXT } else { LINE }))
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
                        *s.edit_effect() = Effect::default();
                        if s.page == Page::Keyboard {
                            s.lights.paint = [None; 87];
                            s.lights.per_key = false;
                            s.lights.undo.clear();
                        }
                    })),
            )
            .child(colors)
            .child(
                tap("custom-color", cx, move |s| {
                    s.picker = Some(picker::Picker::new(e.color, s.palette))
                })
                .gap(px(12.))
                .h(px(34.))
                .px(px(8.))
                .border_1()
                .border_color(rgb(LINE))
                .child(div().w(px(42.)).h(px(17.)).bg(rgb(e.color)))
                .child(format!("#{:06X}", e.color))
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
        if !painting && (1..5).contains(&e.mode) {
            panel = panel.child(slider(
                "速度",
                Drag::Speed,
                e.speed,
                format!("{}%", e.speed),
                cx,
            ));
        }
        let running = self.data.lighting_session.is_some();
        if !painting || running {
            let keyboard = self.page == Page::Keyboard;
            let mask = if keyboard {
                8
            } else {
                self.lights
                    .sync
                    .iter()
                    .enumerate()
                    .fold(0u8, |m, (i, on)| m | ((*on as u8) << i))
            };
            panel = panel
                .child(btn(
                    if running {
                        "释放 Aura 控制权"
                    } else {
                        "应用到设备"
                    },
                    cx,
                    move |s| {
                        if !s.smoke {
                            s.data.apply_aura(mask, e)
                        }
                    },
                ))
                .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(
                    if self.data.lighting_note.is_empty() {
                        "应用将由 Aura SDK 接管灯光。退出时释放控制权。".to_owned()
                    } else {
                        self.data.lighting_note.clone()
                    },
                ));
        }
        panel
    }
    fn animation(&self, e: Effect, win: &Window) -> f32 {
        if self.picker.is_none() && (1..5).contains(&e.mode) && win.is_window_active() {
            win.request_animation_frame();
        }
        self.started.elapsed().as_secs_f32()
    }

    pub fn effects(&self, w: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let e = self.lights.aura;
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
                        .child(self.device(i, ((w - 368.) / 6.).min(110.)))
                        .child(label(*kind, 13., MUTED))
                        .child(self.led(t)),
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
            .child(previews);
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
        let mut left = col().flex_1().gap(px(16.));
        if l.per_key {
            left = left
                .child(heading("逐键配色"))
                .child(label(
                    format!(
                        "已上色 {} / 87 键    ·    选择颜色后点击键帽",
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
                );
        } else {
            left = left
                .child(heading("基本灯效"))
                .child(self.modes(e, cx))
                .child(label(
                    if l.sync[3] {
                        "跟随 Aura 同步，编辑后切换为独立预览。"
                    } else {
                        "独立配色，不影响其他设备。"
                    },
                    13.,
                    DIM,
                ));
        }
        col()
            .gap(px(21.))
            .child(
                row()
                    .justify_between()
                    .child(bold("CHERRY MX 1.1 TKL", 27.))
                    .child(
                        row()
                            .gap(px(19.))
                            .child(link("同步设备", cx, |s| s.page = Page::Sync))
                            .child(
                                tap("follow", cx, |s| s.lights.toggle(3))
                                    .gap(px(10.))
                                    .child("参与灯效同步")
                                    .child(
                                        row()
                                            .w(px(43.))
                                            .h(px(21.))
                                            .px(px(3.))
                                            .bg(rgb(LINE))
                                            .rounded(px(3.))
                                            .when(l.sync[3], |d| d.justify_end())
                                            .child(
                                                div()
                                                    .size(px(15.))
                                                    .rounded(px(2.))
                                                    .bg(rgb(if l.sync[3] { CYAN } else { DIM })),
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
                        format!(
                            "{}    ·    逐键仅预览，整盘需 Aura SDK 支持",
                            self.data.hid("046A:01BC")
                        ),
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
    fn tkl_is_complete() {
        let keys = layout();
        assert_eq!(keys.len(), 87);
        assert!(keys.iter().all(|k| k.x + k.width <= 18.5));
        assert_eq!(group_keys(&["W", "A", "S", "D"]).len(), 4);
    }
    #[test]
    fn custom_edits_do_not_overwrite_sync() {
        let mut lights = Lights::default();
        lights.aura.color = 0x123456;
        lights.detach();
        lights.paint(&[2]);
        assert!(!lights.sync[3]);
        assert_eq!(lights.paint[2], Some(0x123456));
        assert_eq!(lights.undo[0][2], None);
    }
}
