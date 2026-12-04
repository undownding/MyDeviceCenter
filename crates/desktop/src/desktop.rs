mod assets;
mod aura;
mod config;
mod fan;
mod home;
mod lighting;
mod picker;
mod telemetry;
mod widgets;

use crate::worker;
use gpui::{
    AnyElement, App, Application, Background, Bounds, Context, Div, ElementId, FocusHandle,
    FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, PathBuilder,
    Pixels, Point, SharedString, Stateful, StyledImage, Svg, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowOptions, canvas, div, fill, img, linear_color_stop, linear_gradient,
    point, prelude::*, px, relative, rgb, rgba, size, svg, transparent_black,
};
use std::time::Instant;
use telemetry::Telemetry;
use widgets::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Fan,
    Sync,
    Effects,
    Keyboard,
    Settings,
}

struct Desktop {
    data: Telemetry,
    page: Page,
    collapsed: bool,
    config: config::Config,
    picker: Option<picker::Picker>,
    palette: [Option<u32>; 8],
    fan: fan::Fans,
    lights: lighting::Lights,
    drag: Option<(Drag, Bounds<Pixels>)>,
    focus: FocusHandle,
    started: Instant,
    board_image: Option<assets::BoardArt>,
    smoke: bool,
}

impl Desktop {
    fn new(window: &mut Window, cx: &mut Context<Self>, smoke: bool) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let config = config::Config::load();
        let mut data = Telemetry::start(cx, smoke);
        if config.should_prompt(smoke) {
            data.toggle();
        }
        Self {
            data,
            page: Page::Home,
            collapsed: false,
            config,
            picker: None,
            palette: picker::load(),
            fan: Default::default(),
            lights: Default::default(),
            drag: None,
            focus,
            started: Instant::now(),
            board_image: assets::BoardArt::load(),
            smoke,
        }
    }

    fn titlebar(&self, window: &Window) -> Div {
        use WindowControlArea::*;
        let status = if let Some(s) = &self.data.sample {
            let gpu = s
                .nvidia_gpu_0
                .as_ref()
                .ok()
                .and_then(|gpu| gpu.usage_percent)
                .map_or("—".into(), |n| format!("{n}%"));
            format!(
                "CPU  {:.0}%       GPU  {gpu}       内存  {:.0}%",
                s.cpu_usage_percent,
                100.0 * s.memory.used_bytes as f64 / s.memory.total_bytes.max(1) as f64
            )
        } else if self.data.error.is_some() {
            "采集失败".into()
        } else {
            "正在读取硬件".into()
        };
        let mut bar = row()
            .h(px(42.))
            .flex_none()
            .bg(rgb(0x19191b))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .flex_1()
                    .h_full()
                    .px(px(17.))
                    .gap(px(11.))
                    .window_control_area(Drag)
                    .child(icon("brand", 24., RED))
                    .child(bold("MyDeviceCenter", 15.))
                    .child(div().flex_1())
                    .child(label(status, 12., MUTED))
                    .child(div().mx(px(6.)).w(px(1.)).h(px(13.)).bg(rgb(0x45454a)))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(
                        if self.data.sample.is_some() {
                            CYAN
                        } else {
                            RED
                        },
                    )))
                    .child(label(self.data.time.clone(), 12., TEXT))
                    .child(label(self.data.status(), 12., MUTED))
                    .child(div().w(px(8.))),
            );
        for (id, area) in [
            ("min", Min),
            (
                if window.is_maximized() {
                    "restore"
                } else {
                    "max"
                },
                Max,
            ),
            ("close", Close),
        ] {
            bar = bar.child(
                row()
                    .id(id)
                    .w(px(47.))
                    .h_full()
                    .justify_center()
                    .window_control_area(area)
                    .hover(move |s| s.bg(rgb(if id == "close" { 0xd62437 } else { 0x353539 })))
                    .child(icon(id, 17., TEXT)),
            );
        }
        bar
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let mut side = col()
            .flex_none()
            .w(px(self.rail_width()))
            .h_full()
            .bg(rgb(0x19191b))
            .child(
                tap("menu", cx, |s| s.collapsed = !s.collapsed)
                    .h(px(54.))
                    .pl(px(19.))
                    .child(icon("menu", 19., MUTED)),
            );
        for (idx, (page, name, glyph)) in [
            (Page::Home, "控制面板", "home"),
            (Page::Fan, "风扇调节", "fan"),
            (Page::Sync, "灯效 & Aura Sync", "lighting"),
            (Page::Keyboard, "CHERRY 键盘", "keyboard"),
        ]
        .into_iter()
        .enumerate()
        {
            if idx == 1 || idx == 3 {
                side = side.child(
                    div()
                        .h(px(if self.collapsed { 19. } else { 49. }))
                        .pl(px(19.))
                        .pt(px(22.))
                        .when(!self.collapsed, |d| {
                            d.child(label(if idx == 1 { "硬件管理" } else { "外设" }, 12., DIM))
                        }),
                );
            }
            let active = self.page == page || (self.page == Page::Effects && page == Page::Sync);
            side = side.child(
                tap(("nav", idx), cx, move |s| s.page = page)
                    .h(px(49.))
                    .pl(px(15.))
                    .gap(px(14.))
                    .border_l_4()
                    .border_color(if active {
                        rgb(RED).into()
                    } else {
                        transparent_black()
                    })
                    .when(active, |d| d.bg(gradient(0x511b24, 0x20191c)))
                    .child(icon(glyph, 19., if active { TEXT } else { MUTED }))
                    .when(!self.collapsed, |d| {
                        d.child(label(name, 15., if active { TEXT } else { MUTED }))
                    }),
            );
        }
        side.child(div().flex_1()).child(
            tap("settings", cx, |s| s.page = Page::Settings)
                .when(self.page == Page::Settings, |d| {
                    d.bg(gradient(0x511b24, 0x20191c))
                        .border_l_4()
                        .border_color(rgb(RED))
                })
                .h(px(64.))
                .gap(px(14.))
                .pl(px(19.))
                .border_t_1()
                .border_color(rgb(LINE))
                .child(icon("settings", 19., MUTED))
                .when(!self.collapsed, |d| d.child("监控与权限")),
        )
    }

    fn rail_width(&self) -> f32 {
        if self.collapsed { 58. } else { 196. }
    }

    fn key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        if k == "escape" {
            self.picker = None;
            if self.page == Page::Settings {
                self.page = Page::Home;
            }
            self.drag = None;
        } else if let Some(p) = &mut self.picker {
            if k == "enter" {
                self.commit_color()
            } else {
                p.input(k)
            }
        } else if self.page == Page::Fan {
            self.fan.nudge(k)
        }
        cx.notify()
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let w = f32::from(viewport.width) - self.rail_width() - 72.;
        let h = f32::from(viewport.height) - 42.;
        let page = match self.page {
            Page::Home => self.home(w, h, cx),
            Page::Fan => self.fans(w, h, cx),
            Page::Sync => self.sync(w, cx),
            Page::Effects => self.effects(w, window, cx),
            Page::Keyboard => self.keyboard(w, h, window, cx),
            Page::Settings => self.settings_panel(cx),
        };
        let main = div()
            .id(("page", self.page as usize))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .child(
                col()
                    .w_full()
                    .px(px(36.))
                    .pt(px(28.))
                    .pb(px(36.))
                    .child(page),
            );
        let mut root = col()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.))
            .line_height(relative(1.45))
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) && s.drag.is_some() {
                    s.adjust(e.position, false);
                    cx.notify()
                } else {
                    s.drag = None;
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, _| s.drag = None))
            .child(self.titlebar(window))
            .child(
                // A tracked focus handle prevents the default mouse-down action.
                // Keep it off the non-client area so Windows handles caption commands.
                row()
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.sidebar(cx))
                    .child(main),
            );
        if self.picker.is_some() {
            let dialog = self.color_dialog(cx);
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(42.))
                    .occlude()
                    .bg(rgba(0x000000aa))
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(dialog),
            );
        }
        root
    }
}

pub fn run(smoke: bool) -> std::io::Result<()> {
    Application::new()
        .with_assets(assets::Icons)
        .run(move |cx: &mut App| {
            let mut initial = size(px(1440.), px(900.));
            if let Some(display) = cx.primary_display() {
                let size = display.bounds().size;
                initial.width = initial.width.min(size.width * 0.94);
                initial.height = initial.height.min(size.height * 0.90);
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, initial, cx))),
                window_min_size: Some(size(px(980.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("MyDeviceCenter".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                focus: !smoke,
                ..Default::default()
            };
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            cx.open_window(options, |window, cx| {
                cx.new(|cx| Desktop::new(window, cx, smoke))
            })
            .expect("Failed to create desktop window");
            if !smoke {
                cx.activate(true);
            }
        });
    Ok(())
}
