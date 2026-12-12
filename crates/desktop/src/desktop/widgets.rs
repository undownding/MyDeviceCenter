use super::*;
use std::{cell::Cell, rc::Rc};

pub const BG: u32 = 0x101011;
pub const PANEL: u32 = 0x1c1c1f;
pub const LINE: u32 = 0x343438;
pub const RED: u32 = 0xff243e;
pub const RED_LIGHT: u32 = 0xff7585;
pub const TEXT: u32 = 0xf2f2f4;
pub const MUTED: u32 = 0xbcbcc3;
pub const DIM: u32 = 0x93939e;

pub fn ui_font() -> gpui::Font {
    gpui::Font {
        fallbacks: Some(gpui::FontFallbacks(
            vec!["Noto Sans SC".into(), "Microsoft YaHei UI".into()].into(),
        )),
        features: gpui::FontFeatures(vec![("kern".into(), 1), ("tnum".into(), 1)].into()),
        ..gpui::font("Segoe UI")
    }
}

pub fn row() -> Div {
    div().flex().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
pub fn label(text: impl Into<SharedString>, size: f32, color: u32) -> Div {
    // Use even line boxes so vertically centered readouts land on whole pixels.
    let line_height = match size as u32 {
        0..=12 => 18.,
        13..=14 => 20.,
        15..=16 => 24.,
        _ => 28.,
    };
    div()
        .text_size(px(size))
        .line_height(px(line_height))
        .text_color(rgb(color))
        .whitespace_nowrap()
        .child(text.into())
}
pub fn bold(text: impl Into<SharedString>, size: f32) -> Div {
    label(text, size, TEXT).font_weight(FontWeight::SEMIBOLD)
}
pub fn page_title(text: &'static str) -> Div {
    bold(text, 24.).line_height(px(32.))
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
        .gap(px(8.))
        .child(icon("stripes", 22., RED))
        .child(label(text, 16., TEXT).font_weight(FontWeight::MEDIUM))
}
pub fn gradient(a: u32, b: u32) -> Background {
    linear_gradient(
        90.,
        linear_color_stop(rgb(a), 0.),
        linear_color_stop(rgb(b), 1.),
    )
}
pub fn accent_gradient() -> Background {
    gradient(RED_LIGHT, RED)
}
pub fn tap(
    id: impl Into<ElementId>,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    tap_with_context(id, cx, move |s, _| act(s))
}
fn tap_with_context(
    id: impl Into<ElementId>,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x2b2b30)))
        .active(|s| s.opacity(0.74))
        .on_click(cx.listener(move |s, _, _, cx| {
            act(s, cx);
            cx.notify()
        }))
}
pub fn btn(
    name: &'static str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    btn_enabled(name, true, cx, act)
}
pub fn btn_enabled(
    name: &'static str,
    enabled: bool,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    btn_with_context(name, enabled, cx, move |s, _| act(s))
}
pub fn btn_with_context(
    name: &'static str,
    enabled: bool,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop, &mut Context<Desktop>) + 'static,
) -> Stateful<Div> {
    let button = if enabled {
        tap_with_context(name, cx, act)
    } else {
        // 禁用时保留按钮布局，不注册点击和悬停交互。
        row().id(name).opacity(0.45)
    };
    button
        .px(px(13.))
        .h(px(32.))
        .text_size(px(13.))
        .line_height(px(20.))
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
    tab_enabled(name, selected, true, cx, act)
}
pub fn tab_enabled(
    name: &'static str,
    selected: bool,
    enabled: bool,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    let base = if enabled {
        tap(name, cx, act)
    } else {
        row().id(name).opacity(0.45)
    };
    base.justify_center()
        .px(px(20.))
        .h(px(36.))
        .border_b_2()
        .text_color(rgb(MUTED))
        .border_color(rgb(LINE))
        .when(selected, |d| {
            d.bg(gradient(0x32171c, 0x211518))
                .border_color(rgb(RED))
                .text_color(rgb(TEXT))
                .font_weight(FontWeight::MEDIUM)
        })
        .child(name)
}
pub fn link(
    name: &'static str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    link_id(name, name, cx, act)
}
pub fn link_id(
    id: impl Into<ElementId>,
    name: &'static str,
    cx: &mut Context<Desktop>,
    act: impl Fn(&mut Desktop) + 'static,
) -> Stateful<Div> {
    tap(id, cx, act)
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
            Drag::StripLength => self.lights.set_leds((x * 119.).round() as u8 + 1),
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
    slider_enabled(name, kind, pct, unit, true, cx)
}
pub fn slider_enabled(
    name: &'static str,
    kind: Drag,
    pct: u8,
    unit: String,
    enabled: bool,
    cx: &mut Context<Desktop>,
) -> Div {
    let paint = move |b: Bounds<Pixels>, window: &mut Window| {
        let y = b.center().y;
        let x = b.left() + b.size.width * (pct as f32 / 100.);
        window.paint_quad(fill(
            Bounds::new(point(b.left(), y - px(2.)), size(b.size.width, px(4.))),
            rgb(0x3b3b40),
        ));
        window.paint_quad(fill(
            Bounds::new(point(b.left(), y - px(2.)), size(x - b.left(), px(4.))),
            accent_gradient(),
        ));
        window.paint_quad(
            fill(
                Bounds::new(point(x - px(5.), y - px(7.)), size(px(10.), px(14.))),
                rgb(TEXT),
            )
            .corner_radii(px(2.)),
        );
    };
    let track = if enabled {
        surface(kind, cx, paint).h(px(22.)).w_full()
    } else {
        div()
            .relative()
            .h(px(22.))
            .w_full()
            .child(canvas(|_, _, _| {}, move |b, _, w, _| paint(b, w)).size_full())
    };
    col()
        .gap(px(3.))
        .when(!enabled, |d| d.opacity(0.45))
        .child(
            row()
                .justify_between()
                .child(label(name, 13., MUTED))
                .child(label(unit, 13., TEXT)),
        )
        .child(track)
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
    line_rgba(window, pts, width, (color << 8) | 0xff);
}
pub fn line_rgba(window: &mut Window, pts: &[Point<Pixels>], width: f32, color: u32) {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(pts[0]);
    for &p in &pts[1..] {
        path.line_to(p);
    }
    if let Ok(p) = path.build() {
        window.paint_path(p, rgba(color))
    }
}
