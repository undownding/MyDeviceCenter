use super::*;
use std::path::PathBuf;

type Palette = [Option<u32>; 8];
fn file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("MyDeviceCenter/palette.json"))
}
pub fn load() -> Palette {
    file()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|v| serde_json::from_slice::<Palette>(&v).ok())
        .filter(|p| p.iter().flatten().all(|&v| v <= 0xffffff))
        .unwrap_or_default()
}

pub fn hsv(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.) / 60.;
    let c = v * s;
    let x = c * (1. - (h % 2. - 1.).abs());
    let (r, g, b) = match h as u8 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let channel = |a: f32| ((a + v - c) * 255.).round().clamp(0., 255.) as u32;
    channel(r) << 16 | channel(g) << 8 | channel(b)
}
#[derive(Clone)]
pub struct Picker {
    h: f32,
    s: f32,
    v: f32,
    field: Option<usize>,
    buffer: String,
    selected: Option<usize>,
    palette: Palette,
}
impl Picker {
    pub fn new(color: u32, palette: Palette) -> Self {
        let mut p = Self {
            h: 0.,
            s: 0.,
            v: 0.,
            field: None,
            buffer: String::new(),
            selected: None,
            palette,
        };
        p.select(color);
        p
    }
    fn select(&mut self, color: u32) {
        let [r, g, b] = [16, 8, 0].map(|i| ((color >> i) & 255u32) as f32 / 255.);
        self.v = r.max(g).max(b);
        let d = self.v - r.min(g).min(b);
        self.s = if self.v == 0. { 0. } else { d / self.v };
        if d > 0. {
            self.h = 60.
                * (if self.v == r {
                    (g - b) / d
                } else if self.v == g {
                    2. + (b - r) / d
                } else {
                    4. + (r - g) / d
                })
                .rem_euclid(6.);
        }
        self.field = None;
    }
    fn color(&self) -> u32 {
        hsv(self.h, self.s, self.v)
    }
    fn valid(&self) -> bool {
        match self.field {
            None => true,
            Some(3) => self.buffer.len() == 6 && u32::from_str_radix(&self.buffer, 16).is_ok(),
            Some(_) => self.buffer.parse::<u8>().is_ok(),
        }
    }
    pub fn input(&mut self, k: &str) {
        if k == "tab" {
            self.field = Some(self.field.map_or(0, |i| (i + 1) % 4));
            self.buffer.clear();
            return;
        }
        let Some(i) = self.field else { return };
        if k == "backspace" {
            self.buffer.pop();
        } else if k.len() == 1
            && k.as_bytes()[0].is_ascii_hexdigit()
            && (i == 3 || k.as_bytes()[0].is_ascii_digit())
        {
            if self.buffer.len() >= if i == 3 { 6 } else { 3 } {
                self.buffer.clear();
            }
            self.buffer.push_str(&k.to_uppercase());
        } else {
            return;
        }
        if !self.valid() {
            return;
        }
        let color = if i == 3 {
            u32::from_str_radix(&self.buffer, 16).unwrap()
        } else {
            let shift = 16 - i * 8;
            (self.color() & !(255 << shift)) | (self.buffer.parse::<u32>().unwrap() << shift)
        };
        self.select(color);
        self.field = Some(i);
    }
    pub fn drag(&mut self, kind: Drag, x: f32, y: f32, first: bool) {
        self.field = None;
        match kind {
            Drag::Square => {
                self.s = x;
                self.v = 1. - y;
            }
            Drag::Hue => {
                if first && (x - 0.5).hypot(y - 0.5) < 0.38 {
                    return;
                }
                self.h = (x - 0.5).atan2(0.5 - y).to_degrees().rem_euclid(360.);
            }
            _ => {}
        }
    }
}
fn ring(bounds: Bounds<Pixels>, win: &mut Window, h: f32) {
    let center = bounds.center();
    let radius = bounds.size.width * 0.45;
    let pos = |degree: f32| {
        point(
            center.x + radius * degree.to_radians().sin(),
            center.y - radius * degree.to_radians().cos(),
        )
    };
    for i in 0..120 {
        let a = i as f32 * 3.;
        line(win, &[pos(a - 0.3), pos(a + 3.3)], 21., hsv(a, 1., 1.));
    }
    dot(win, pos(h), 10., BG);
    dot(win, pos(h), 8., TEXT);
    dot(win, pos(h), 5., hsv(h, 1., 1.));
}
fn square(b: Bounds<Pixels>, win: &mut Window, p: &Picker) {
    win.paint_quad(fill(b, gradient(0xffffff, hsv(p.h, 1., 1.))));
    win.paint_quad(fill(
        b,
        linear_gradient(
            180.,
            linear_color_stop(rgba(0), 0.),
            linear_color_stop(rgb(0), 1.),
        ),
    ));
    let pos = point(
        b.left() + b.size.width * p.s,
        b.bottom() - b.size.height * p.v,
    );
    dot(win, pos, 7., BG);
    dot(win, pos, 6., TEXT);
    dot(win, pos, 4., p.color());
}
impl Desktop {
    pub fn commit_color(&mut self) {
        if !self.picker.as_ref().is_some_and(Picker::valid) {
            return;
        }
        let p = self.picker.take().unwrap();
        self.set_color(p.color());
        if self.palette != p.palette {
            self.palette = p.palette;
            if let Some(path) = file()
                && let Some(dir) = path.parent()
            {
                let _ = std::fs::create_dir_all(dir)
                    .and_then(|_| std::fs::write(path, serde_json::to_vec(&self.palette)?));
            }
        }
    }
    pub fn color_dialog(&self, cx: &mut Context<Self>) -> Div {
        let p = self.picker.as_ref().unwrap();
        let hue = p.h;
        let state = p.clone();
        let color = p.color();
        let wheel = div()
            .relative()
            .size(px(252.))
            .child(widgets::surface(Drag::Hue, cx, move |b, w| ring(b, w, hue)).size_full())
            .child(
                widgets::surface(Drag::Square, cx, move |b, w| square(b, w, &state))
                    .absolute()
                    .left(px(57.))
                    .top(px(57.))
                    .size(px(138.))
                    .occlude(),
            );
        let mut fields = col().w(px(161.)).gap(px(10.)).child(
            row()
                .justify_between()
                .child(
                    div()
                        .w(px(113.))
                        .h(px(31.))
                        .bg(rgb(color))
                        .border_1()
                        .border_color(rgb(MUTED)),
                )
                .child(
                    tap("add", cx, |s| {
                        if let Some(p) = &mut s.picker {
                            let i = p
                                .palette
                                .iter()
                                .position(Option::is_none)
                                .or(p.selected)
                                .unwrap_or(0);
                            p.palette[i] = Some(p.color());
                            p.selected = Some(i)
                        }
                    })
                    .justify_center()
                    .size(px(32.))
                    .child(bold("+", 23.)),
                ),
        );
        for (i, name) in ["红", "绿", "蓝", "HEX"].into_iter().enumerate() {
            let active = p.field == Some(i);
            let val = if active {
                format!("{}│", p.buffer)
            } else if i == 3 {
                format!("#{color:06X}")
            } else {
                ((color >> (16 - i * 8)) & 255).to_string()
            };
            fields = fields.child(
                row()
                    .justify_between()
                    .child(label(name, 14., MUTED))
                    .child(
                        tap(("rgb", i), cx, move |s| {
                            if let Some(p) = &mut s.picker {
                                p.field = Some(i);
                                p.buffer.clear()
                            }
                        })
                        .justify_center()
                        .w(px(112.))
                        .h(px(33.))
                        .border_1()
                        .border_color(rgb(if active {
                            if p.valid() { CYAN } else { RED }
                        } else {
                            0x636369
                        }))
                        .rounded(px(3.))
                        .child(val),
                    ),
            );
        }
        let mut stdcolors = row().justify_between();
        let mut saved = row().justify_between();
        for (i, c) in [
            0xff0000, 0xff6600, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0,
        ]
        .into_iter()
        .enumerate()
        {
            stdcolors = stdcolors.child(
                tap(("std", i), cx, move |s| {
                    if let Some(p) = &mut s.picker {
                        p.select(c)
                    }
                })
                .size(px(34.))
                .justify_center()
                .border_1()
                .border_color(rgb(0x66666a))
                .child(div().size(px(24.)).bg(rgb(c))),
            );
            saved = saved.child(
                tap(("saved", i), cx, move |s| {
                    if let Some(p) = &mut s.picker {
                        p.selected = Some(i);
                        if let Some(c) = p.palette[i] {
                            p.select(c)
                        } else {
                            p.palette[i] = Some(p.color())
                        }
                    }
                })
                .size(px(34.))
                .justify_center()
                .border_1()
                .border_color(rgb(if p.selected == Some(i) {
                    CYAN
                } else {
                    0x66666a
                }))
                .child(div().size(px(24.)).bg(rgb(p.palette[i].unwrap_or(PANEL)))),
            );
        }
        col()
            .w(px(526.))
            .border_1()
            .border_color(rgb(0x64646a))
            .bg(rgb(0x111113))
            .child(
                row()
                    .px(px(24.))
                    .pt(px(13.))
                    .justify_between()
                    .child(bold("色彩", 18.))
                    .child(
                        tap("cancel-x", cx, |s| s.picker = None).child(icon("close", 19., TEXT)),
                    ),
            )
            .child(
                row()
                    .px(px(28.))
                    .py(px(12.))
                    .justify_between()
                    .child(wheel)
                    .child(fields),
            )
            .child(
                col()
                    .bg(rgb(PANEL))
                    .px(px(30.))
                    .py(px(16.))
                    .gap(px(11.))
                    .child(label("标准颜色", 14., TEXT))
                    .child(stdcolors)
                    .child(row().justify_between().child("自定义颜色").child(link(
                        "删除所选",
                        cx,
                        |s| {
                            if let Some(p) = &mut s.picker
                                && let Some(i) = p.selected.take()
                            {
                                p.palette[i] = None
                            }
                        },
                    )))
                    .child(saved)
                    .child(
                        row()
                            .mt(px(6.))
                            .justify_end()
                            .gap(px(14.))
                            .child(
                                btn("确定", cx, Self::commit_color)
                                    .w(px(107.))
                                    .when(!p.valid(), |d| d.opacity(0.45)),
                            )
                            .child(btn("取消", cx, |s| s.picker = None).w(px(107.))),
                    ),
            )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_roundtrip() {
        for c in [
            0, 0xffffff, 0x808080, 0x0142ff, 0xac2331, 0x23ff40, 0xff4400,
        ] {
            assert_eq!(Picker::new(c, [None; 8]).color(), c);
        }
    }
    #[test]
    fn numeric_input_checks_range() {
        let mut p = Picker::new(0, [None; 8]);
        p.field = Some(0);
        for k in ["2", "5", "6"] {
            p.input(k)
        }
        assert!(!p.valid());
        p.input("backspace");
        p.input("5");
        assert_eq!(p.color(), 0xff0000);
    }
}
