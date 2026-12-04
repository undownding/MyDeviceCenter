use super::*;
use std::{cell::Cell, rc::Rc};

pub const BG: u32 = 0x101011;
pub const PANEL: u32 = 0x1c1c1f;
pub const LINE: u32 = 0x343438;
pub const RED: u32 = 0xff243e;
pub const CYAN: u32 = 0x20e8e5;
pub const TEXT: u32 = 0xf2f2f4;
pub const MUTED: u32 = 0xbcbcc3;
pub const DIM: u32 = 0x93939e;
pub fn row() -> Div {
    div().flex().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
pub fn label(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgb(color))
        .whitespace_nowrap()
        .child(text.into())
}
pub fn bold(text: impl Into<SharedString>, size: f32) -> Div {
    label(text, size, TEXT).font_weight(FontWeight::BOLD)
}
pub fn icon(id: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(id)
        .size(px(size))
        .flex_none()
        .text_color(rgb(color))
}
pub fn heading(text: &'static str) -> Div {
    row()
        .gap(px(10.))
        .child(icon("stripes", 30., RED))
        .child(bold(text, 17.))
}
pub fn gradient(a: u32, b: u32) -> Background {
    linear_gradient(
        90.,
        linear_color_stop(rgb(a), 0.),
        linear_color_stop(rgb(b), 1.),
    )
}
pub fn tap(
    id: impl Into<ElementId>,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x2b2b30)))
        .active(|s| s.opacity(0.74))
        .on_click(cx.listener(move |s, _, _, cx| {
            act(s);
            cx.notify()
        }))
}
pub fn btn(
    name: &'static str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    tap(name, cx, act)
        .px(px(15.))
        .h(px(35.))
        .border_1()
        .border_color(rgb(0x5b5b61))
        .rounded(px(3.))
        .justify_center()
        .child(name)
}
pub fn tab(
    name: &'static str,
    selected: bool,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    tap(name, cx, act)
        .justify_center()
        .w(px(146.))
        .h(px(46.))
        .border_b_2()
        .text_color(rgb(MUTED))
        .border_color(rgb(LINE))
        .when(selected, |d| {
            d.bg(gradient(0x32171c, 0x211518))
                .border_color(rgb(RED))
                .text_color(rgb(TEXT))
                .font_weight(FontWeight::BOLD)
        })
        .child(name)
}
pub fn link(
    name: &'static str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    tap(name, cx, act)
        .h(px(32.))
        .gap(px(7.))
        .px(px(6.))
        .child(label(name, 13., MUTED))
        .child(icon("go", 13., MUTED))
}

#[derive(Clone, Copy)]
pub enum Drag {
    StripLength,
    Brightness,
    Speed,
    Duty,
    Rise,
    Fall,
    Curve,
    Hue,
    Square,
}
pub fn surface(
    kind: Drag,
    cx: &mut Context<Desktop>,
    paint: impl FnOnce(Bounds<Pixels>, &mut Window) + 'static,
) -> Div {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let hit = bounds.clone();
    div()
        .relative()
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                s.drag = Some((kind, hit.get()));
                s.adjust(e.position, true);
                cx.notify()
            }),
        )
        .child(canvas(move |b, _, _| bounds.set(b), move |b, _, w, _| paint(b, w)).size_full())
}

impl Desktop {
    pub fn adjust(&mut self, pos: Point<Pixels>, first: bool) {
        let Some((kind, b)) = self.drag else { return };
        let x = (f32::from(pos.x - b.origin.x) / f32::from(b.size.width).max(1.)).clamp(0., 1.);
        let y = (f32::from(pos.y - b.origin.y) / f32::from(b.size.height).max(1.)).clamp(0., 1.);
        let pct = (100. * x).round() as u8;
        match kind {
            Drag::StripLength => self.lights.leds = (x * 119.).round() as u8 + 1,
            Drag::Brightness | Drag::Speed => {
                let l = self.edit_effect();
                if matches!(kind, Drag::Brightness) {
                    l.brightness = pct
                } else {
                    l.speed = pct
                }
            }
            Drag::Duty | Drag::Rise | Drag::Fall | Drag::Curve => self.fan.drag(kind, x, y, first),
            Drag::Hue | Drag::Square => {
                if let Some(p) = &mut self.picker {
                    p.drag(kind, x, y, first)
                }
            }
        }
    }
}
pub fn slider(
    name: &'static str,
    kind: Drag,
    pct: u8,
    unit: String,
    cx: &mut Context<Desktop>,
) -> Div {
    col()
        .gap(px(3.))
        .child(
            row()
                .justify_between()
                .child(label(name, 13., MUTED))
                .child(label(unit, 13., TEXT)),
        )
        .child(
            surface(kind, cx, move |b, window| {
                let y = b.center().y;
                let x = b.left() + b.size.width * (pct as f32 / 100.);
                window.paint_quad(fill(
                    Bounds::new(point(b.left(), y - px(2.)), size(b.size.width, px(4.))),
                    rgb(0x3b3b40),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(b.left(), y - px(2.)), size(x - b.left(), px(4.))),
                    gradient(0xb7fffa, CYAN),
                ));
                window.paint_quad(
                    fill(
                        Bounds::new(point(x - px(5.), y - px(7.)), size(px(10.), px(14.))),
                        rgb(TEXT),
                    )
                    .corner_radii(px(2.)),
                );
            })
            .h(px(22.))
            .w_full(),
        )
}
pub fn dot(window: &mut Window, p: Point<Pixels>, radius: f32, color: u32) {
    let r = px(radius);
    window.paint_quad(
        fill(
            Bounds::new(point(p.x - r, p.y - r), size(r * 2., r * 2.)),
            rgb(color),
        )
        .corner_radii(r),
    );
}
pub fn line(window: &mut Window, pts: &[Point<Pixels>], width: f32, color: u32) {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(pts[0]);
    for &p in &pts[1..] {
        path.line_to(p);
    }
    if let Ok(p) = path.build() {
        window.paint_path(p, rgb(color))
    }
}
